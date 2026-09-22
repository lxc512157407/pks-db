//! DuckDB 微基准对照（plan47：PKS-DB vs DuckDB 的单表微操作对拍）
//!
//! ## 为什么单独一个 bench
//!
//! `benches/tpch_bench.rs` 的 DuckDB 臂测的是 22 条分析型查询（多表 JOIN +
//! 聚合），回答"OLAP 负载下我们与 DuckDB 差多少"。但它回答不了更基础的问题：
//! **点查、范围扫、Top-K、窄投影这些微操作上，两边各是什么量级？**
//! TPC-H 把这些操作埋在复杂查询里，归因时互相纠缠。本 bench 把它们拆开单测。
//!
//! ## 场景（单表 micro，默认 100 万行）
//!
//! | 场景 | SQL | 考察点 |
//! |:--|:--|:--|
//! | 点查 | `WHERE id = ?` | 主键定位（PKS zone map/bloom vs DuckDB 全扫或 ART 索引）|
//! | 高选择过滤 | `WHERE id < 1000` | 块剪枝能力 |
//! | 低选择过滤 | `WHERE val > ?`（~10%）| 扫描 + 谓词求值 |
//! | 分组聚合 | `GROUP BY cat`（100 组）| 向量化聚合 vs 列存扫描 |
//! | Top-K | `ORDER BY val DESC LIMIT 10` | 排序/堆选择 |
//! | 范围扫 | `WHERE id BETWEEN ? AND ?`（1 万行）| 顺序区间读 |
//! | 窄投影全扫 | `SELECT id, val` | 列裁剪 |
//! | 计数全扫 | `SELECT COUNT(*)` | 元数据捷径 vs 全扫 |
//!
//! ## DuckDB 双形态（公平性关键）
//!
//! DuckDB 是 OLAP 优先，**默认无索引**——点查会走全表扫描。若只测无索引形态，
//! 等于拿 DuckDB 的短处打 PKS 的长处，数字好看但不诚实。因此点查/范围场景
//! 同时报两列：`duckdb`（无索引）与 `duckdb+idx`（建 ART 索引后）。
//!
//! ## 口径
//!
//! - 同数据同 SQL：LCG 确定性生成，两侧逐位一致（PKS 走 DSQP 插入，
//!   DuckDB 走 Appender；加载耗时单独报告，不计入查询）。
//! - MICRO_ROUNDS（默认 5）轮取中位数；MICRO_WARMUP=1 先跑一轮丢弃。
//! - 查询参数是字面量（固定种子），两侧完全相同。
//!
//! 运行：`cargo bench --features manual-bench,sql-full,duckdb-bench --bench duckdb_micro_bench -- --nocapture`
//! 报告输出到 `benches/reports/duckdb_micro_report.md`
//!
//! ⚠️ 非官方任何标准基准（非 TPC-H/非 YCSB），仅作同数据同 SQL 的相对对照。

// duckdb-bench 臂（bundled）在 Windows 上引用 Restart Manager API（rstrtmgr.lib），
// libduckdb-sys 未自动链接导致 LNK1120——与 tpch_bench.rs:21 同一 hack。
#[cfg(all(target_os = "windows", feature = "duckdb-bench"))]
#[link(name = "rstrtmgr")]
unsafe extern "C" {}

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use pks_db::auth::{scope_principal, Principal};
use pks_db::datafusion::PksSessionContext;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{json, Value};

const REPORT_DIR: &str = "benches/reports";

// ════════════════════════════════════════════════════════════════
// 配置
// ════════════════════════════════════════════════════════════════

fn env_usize(k: &str, d: usize) -> usize {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn micro_rows() -> usize {
    env_usize("MICRO_ROWS", 1_000_000)
}
fn micro_rounds() -> usize {
    env_usize("MICRO_ROUNDS", 5).max(1)
}
fn micro_batch() -> usize {
    env_usize("MICRO_BATCH", 10_000)
}
fn cat_cardinality() -> usize {
    env_usize("MICRO_CATS", 100)
}

// ════════════════════════════════════════════════════════════════
// Schema 与数据生成（两侧共用同一 LCG 序列，保证逐位一致）
// ════════════════════════════════════════════════════════════════

fn micro_entity() -> EntityDef {
    EntityDef {
        table_name: "micro".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "cat".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "ts".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 一行微基准数据（两侧同源的中间形态）
#[derive(Clone)]
struct MicroRow {
    id: i64,
    cat: i64,
    val: f64,
    ts: i64,
    name: String,
}

/// 确定性 LCG 生成器（与 tpch_dataset 同族，保证可复现）
struct Lcg(u64);
impl Lcg {
    fn new(seed: u64) -> Self {
        Lcg(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn next_f64_unit(&mut self) -> f64 {
        self.next_u64() as f64 / (u32::MAX as f64)
    }
}

/// 生成第 i 行（i 从 0 开始）。确定性：同 i 永远同值。
fn gen_row(i: usize) -> MicroRow {
    // 每行独立种子，避免串行相关；但仍是 i 的纯函数（可复现）
    let mut r = Lcg::new(0x5EED_0000 ^ (i as u64).wrapping_mul(0x9E3779B97F4A7C15));
    let cat = (r.next_u64() % cat_cardinality() as u64) as i64;
    let val = r.next_f64_unit() * 1000.0;
    let ts = 1_600_000_000 + (r.next_u64() % 31_536_000) as i64;
    let name = format!("row-{i:09}");
    MicroRow { id: i as i64, cat, val, ts, name }
}

// ════════════════════════════════════════════════════════════════
// 查询集（字面量参数，两侧完全一致）
// ════════════════════════════════════════════════════════════════

struct MicroQuery {
    label: &'static str,
    sql: String,
    /// DuckDB 侧是否值得建 ART 索引（点查/范围场景）
    duckdb_index_helps: bool,
}

fn micro_queries(rows: usize) -> Vec<MicroQuery> {
    // 参数取固定值（不依赖随机），保证两侧与多轮之间完全一致
    let point_id = rows / 2; // 中点主键
    let hi_id = rows.saturating_sub(1001); // 范围扫起点
    let val_threshold = 900.0; // ~10% 选择性（val ∈ [0,1000)）
    vec![
        MicroQuery {
            label: "点查 (WHERE id = ?)".into(),
            sql: format!("SELECT * FROM micro WHERE id = {point_id}"),
            duckdb_index_helps: true,
        },
        MicroQuery {
            label: "高选择过滤 (id < 1000)".into(),
            sql: "SELECT COUNT(*) FROM micro WHERE id < 1000".into(),
            duckdb_index_helps: true,
        },
        MicroQuery {
            label: "低选择过滤 (val > 900)".into(),
            sql: format!("SELECT COUNT(*) FROM micro WHERE val > {val_threshold}"),
            duckdb_index_helps: false,
        },
        MicroQuery {
            label: "分组聚合 (GROUP BY cat)".into(),
            sql: "SELECT cat, COUNT(*), AVG(val), SUM(val) FROM micro GROUP BY cat".into(),
            duckdb_index_helps: false,
        },
        MicroQuery {
            label: "Top-K (ORDER BY val LIMIT 10)".into(),
            sql: "SELECT id, val FROM micro ORDER BY val DESC LIMIT 10".into(),
            duckdb_index_helps: true,
        },
        MicroQuery {
            label: "范围扫 (id BETWEEN, 1万行)".into(),
            sql: format!("SELECT COUNT(*) FROM micro WHERE id BETWEEN {hi_id} AND {}", hi_id + 9999),
            duckdb_index_helps: true,
        },
        MicroQuery {
            label: "窄投影全扫 (id, val)".into(),
            sql: "SELECT id, val FROM micro".into(),
            duckdb_index_helps: false,
        },
        MicroQuery {
            label: "计数全扫 (COUNT(*))".into(),
            sql: "SELECT COUNT(*) FROM micro".into(),
            duckdb_index_helps: false,
        },
    ]
}

// ════════════════════════════════════════════════════════════════
// PKS 侧：加载 + 查询
// ════════════════════════════════════════════════════════════════

struct LoadStat {
    table: &'static str,
    rows: usize,
    secs: f64,
}

/// 加载 micro 表到 PKS（内存库或持久化库），同时把同一批数据交给 duckdb_loader
/// 回调——两侧数据严格同源（同一批 MicroRow），杜绝"各自生成漂移"。
///
/// `persist`（MICRO_PERSIST 环境变量）三种形态，用于把"点查慢"的根因钉死：
/// - `None`：内存库（默认）。⚠️ 内存模式 region 永不封存
///   （`region/manager/rotate.rs:18` 的 `if self.memory` 早退），
///   engine 级 `sorted_indexes`/`field_zone` 不重建。
/// - `Some("1")`：持久化库，加载后**不重开**，同进程查。
/// - `Some("reopen")`：持久化库，加载后 drop 再用 `open_path` 重开——
///   模拟真实重启后的索引形态。
fn load_pks(
    db: &PksDb,
    rows: usize,
    batch: usize,
    mut duckdb_loader: impl FnMut(&[MicroRow]),
) -> Vec<LoadStat> {
    db.create_table(micro_entity()).expect("create micro");

    let t0 = Instant::now();
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(scope_principal(
        Some(Principal::super_admin("micro-bench")),
        async {
            let mut buf: Vec<Value> = Vec::with_capacity(batch);
            let mut micro_buf: Vec<MicroRow> = Vec::with_capacity(batch);
            let mut start = 0usize;
            while start < rows {
                let n = batch.min(rows - start);
                buf.clear();
                micro_buf.clear();
                for i in start..start + n {
                    let r = gen_row(i);
                    buf.push(json!({
                        "id": r.id,
                        "cat": r.cat,
                        "val": r.val,
                        "ts": r.ts,
                        "name": r.name,
                    }));
                    micro_buf.push(r);
                }
                // DuckDB 侧同批同源加载
                duckdb_loader(&micro_buf);
                let resp = db
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "micro".into(),
                        data: json!(&*buf),
                        ..Default::default()
                    })
                    .expect("insert 失败");
                assert_eq!(resp.status, "success", "insert 被拒: {:?}", resp.error);
                start += n;
            }
        },
    ));
    vec![LoadStat {
        table: "micro",
        rows,
        secs: t0.elapsed().as_secs_f64(),
    }]
}

/// 按 MICRO_PERSIST 构造 PKS 库。
///
/// 返回 `(db, load_stats, load_secs, mode_label)`。
/// `reopen` 形态需要两阶段：先灌数再 drop，然后用 `open_path` 重开——
/// 这一步很关键，因为 memory 模式 region 永不封存
/// （`rotate.rs:18`），`sorted_indexes`/`field_zone` 重建只发生在封存时，
/// 而重开会从 `.pax` 文件重建全部索引。两形态点查耗时差多少，
/// 就直接回答"点查慢是共享读路径问题还是 memory 模式特有"。
fn build_pks(
    persist: Option<&str>,
    rows: usize,
    batch: usize,
    duckdb_loader: &mut impl FnMut(&[MicroRow]),
) -> (PksDb, Vec<LoadStat>, f64, &'static str) {
    match persist {
        None => {
            let db = pks_db::engine::PksDbBuilder::memory()
                .with_engine("pax")
                .build()
                .expect("build pax memory db");
            let stats = load_pks(&db, rows, batch, duckdb_loader);
            let secs = stats.first().map(|s| s.secs).unwrap_or(0.0);
            (db, stats, secs, "memory")
        }
        Some(mode) => {
            let dir = std::env::temp_dir().join(format!("pks-micro-persist-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("创建持久化目录");

            // 阶段 1：灌数
            let db1 = pks_db::engine::PksDbBuilder::persistent(&dir)
                .with_engine("pax")
                .build()
                .expect("build pax persistent db");
            let stats = load_pks(&db1, rows, batch, duckdb_loader);
            let secs = stats.first().map(|s| s.secs).unwrap_or(0.0);

            if mode == "reopen" {
                // 阶段 2：丢弃后用 open_path 重开（含 recover_from_disk）
                drop(db1);
                let db2 = pks_db::engine::PksDb::open_path(&dir)
                    .unwrap_or_else(|e| panic!("open_path 重开失败 (dir={}): {e:?}", dir.display()));
                (db2, stats, secs, "persistent+reopen")
            } else {
                (db1, stats, secs, "persistent")
            }
        }
    }
}

/// 跑一轮 PKS 查询，返回 (label, elapsed_ms, rows_returned, error)
fn run_pks_queries(ctx: &PksSessionContext, rt: &tokio::runtime::Runtime, queries: &[MicroQuery]) -> Vec<(String, f64, usize, Option<String>)> {
    let mut out = Vec::with_capacity(queries.len());
    for q in queries {
        let t0 = Instant::now();
        let res: Result<usize, String> = (|| {
            let batches = rt.block_on(ctx.sql(&q.sql)).map_err(|e| format!("{e}"))?;
            Ok(batches.iter().map(|b| b.num_rows()).sum())
        })();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match res {
            Ok(n) => out.push((q.label.to_string(), ms, n, None)),
            Err(e) => out.push((q.label.to_string(), ms, 0, Some(e))),
        }
    }
    out
}

// ════════════════════════════════════════════════════════════════
// DuckDB 侧
// ════════════════════════════════════════════════════════════════

#[cfg(feature = "duckdb-bench")]
fn run_duckdb_queries(
    conn: &duckdb::Connection,
    queries: &[MicroQuery],
) -> Vec<(String, f64, usize, Option<String>)> {
    let mut out = Vec::with_capacity(queries.len());
    for q in queries {
        let t0 = Instant::now();
        let res: Result<usize, String> = (|| {
            let mut stmt = conn.prepare(&q.sql).map_err(|e| format!("{e}"))?;
            // Arrow 列式消费（plan47 W2 修正）：此前逐行 `rows.next()` 计数，
            // 每次 ~14ns 的绑定开销让窄投影全扫的 DuckDB 数字虚高一个量级
            // （1M 行 14ms ≈ 纯客户端成本，非 DuckDB 扫描速度）。`query_arrow`
            // 返回 RecordBatch 流，与 PKS 侧 `ctx.sql()` 的 Vec<RecordBatch>
            // 消费形态对称——两边都只付列式批处理的账，测量才对等。
            let batches = stmt
                .query_arrow(&[] as &[&dyn duckdb::ToSql])
                .map_err(|e| format!("{e}"))?;
            Ok(batches.map(|b| b.num_rows()).sum())
        })();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match res {
            Ok(n) => out.push((q.label.to_string(), ms, n, None)),
            Err(e) => out.push((q.label.to_string(), ms, 0, Some(e))),
        }
    }
    out
}

// ════════════════════════════════════════════════════════════════
// 统计与报告
// ════════════════════════════════════════════════════════════════

fn median(xs: &mut [f64]) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if xs.is_empty() {
        0.0
    } else {
        xs[xs.len() / 2]
    }
}

fn peak_rss_mb() -> f64 {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        // edition 2024：extern 块必须显式 unsafe
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn GetProcessMemoryInfo(
                process: *mut core::ffi::c_void,
                ppsmemCounters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        unsafe {
            let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
                return pmc.peak_working_set_size as f64 / (1024.0 * 1024.0);
            }
        }
        0.0
    }
    #[cfg(not(target_os = "windows"))]
    {
        0.0
    }
}

fn write_report(
    path: &Path,
    rows: usize,
    load_secs: f64,
    rounds: usize,
    pks_mode: &str,
    queries: &[MicroQuery],
    pks: &[(String, f64, usize, Option<String>)],
    duck: &[(String, f64, usize, Option<String>)],
    duck_idx: &[(String, f64, usize, Option<String>)],
) -> std::io::Result<()> {
    fs::create_dir_all(REPORT_DIR).ok();
    let mut f = fs::File::create(path)?;

    writeln!(f, "# DuckDB 微基准对照（{} 行 micro 表）", fmt(rows as u64))?;
    writeln!(f)?;
    writeln!(
        f,
        "> 同数据同 SQL（LCG 确定性生成，两侧逐位一致）。MICRO_ROUNDS={} 取中位数，加载耗时 {:.1}s 不计入查询。",
        rounds, load_secs
    )?;
    writeln!(f, ">")?;
    writeln!(
        f,
        "> **PKS 侧形态：`{pks_mode}`**（MICRO_PERSIST 控制：memory / persistent / persistent+reopen）。"
    )?;
    writeln!(
        f,
        "> ⚠️ 形态直接影响点查类场景：内存模式 region 永不封存（`region/manager/rotate.rs:18`），engine 级 `sorted_indexes`/`field_zone` 不重建。"
    )?;
    writeln!(
        f,
        "> DuckDB 1.4.5（bundled，内存库）双形态：`duckdb` 无索引 / `duckdb+idx` 建 ART 索引。"
    )?;
    writeln!(f)?;
    writeln!(
        f,
        "| 场景 | PKS-DB (ms) | DuckDB (ms) | DuckDB+idx (ms) | PKS/DuckDB | PKS/DuckDB+idx | 行数 |"
    )?;
    writeln!(f, "|:--|---:|---:|---:|---:|---:|---:|")?;

    let mut pks_wins = 0usize;
    let mut duck_wins = 0usize;
    for i in 0..pks.len() {
        let (label, pms, prows, perr) = &pks[i];
        let (_, dms, _, _) = &duck[i];
        let (_, dims, _, _) = &duck_idx[i];
        let r_plain = if *dms > 0.0 { pms / dms } else { f64::NAN };
        let r_idx = if *dims > 0.0 { pms / dims } else { f64::NAN };
        if perr.is_some() {
            // PKS 失败：如实标注，不计胜负
        } else if r_idx.is_finite() {
            if r_idx <= 1.0 {
                pks_wins += 1;
            } else {
                duck_wins += 1;
            }
        }
        let err_mark = if perr.is_some() { " ⚠️PKS失败" } else { "" };
        // 索引受益场景打标：读者一眼能看出哪几行的 +idx 列才是对等比较
        let idx_mark = queries
            .get(i)
            .filter(|q| q.duckdb_index_helps)
            .map(|_| " †")
            .unwrap_or("");
        writeln!(
            f,
            "| {label}{err_mark}{idx_mark} | {pms:.2} | {dms:.2} | {dims:.2} | {:.2}x | {:.2}x | {prows} |",
            r_plain, r_idx
        )?;
    }
    writeln!(f)?;
    writeln!(f, "† = DuckDB 建 ART 索引后受益的场景（点查/范围/Top-K）；这些行必须以 `+idx` 列作对等比较。")?;
    writeln!(f)?;
    writeln!(
        f,
        "**汇总：** PKS 更快 {} 项 / DuckDB 更快 {} 项（按 PKS/DuckDB+idx 比值判定）｜**峰值 RSS：** {:.0}MB",
        pks_wins, duck_wins, peak_rss_mb()
    )?;
    writeln!(f)?;
    writeln!(f, "## 诚实声明")?;
    writeln!(f)?;
    writeln!(
        f,
        "- **DuckDB 默认无索引**：点查/范围/Top-K 三行的 `duckdb` 列是全表扫描口径。"
    )?;
    writeln!(
        f,
        "  DuckDB 是 OLAP 优先引擎，主键索引需显式 `CREATE INDEX`（ART）——"
    )?;
    writeln!(
        f,
        "  `duckdb+idx` 列才是它与 PKS 点查能力的对等比较。只报无索引列会高估 PKS。"
    )?;
    writeln!(
        f,
        "- **PKS 侧形态**：PaxBackend 内存库 + PksSessionContext（DataFusion SQL 面）。"
    )?;
    writeln!(
        f,
        "  PKS 的点查/范围优势来自 zone map 块剪枝与主键索引，不是 SQL 层优化。"
    )?;
    writeln!(
        f,
        "- **加载耗时不计入查询**：两侧均单独报告加载时间。DuckDB Appender 列式批量，"
    )?;
    writeln!(
        f,
        "  PKS 走 DSQP JSON 插入（含协议/校验）——加载形态差异是产品定位差异，不是查询能力差异。"
    )?;
    writeln!(
        f,
        "- **两侧消费形态对称**：PKS `ctx.sql()` 与 DuckDB `query_arrow` 均为 Arrow RecordBatch"
    )?;
    writeln!(
        f,
        "  列式消费（plan47 W2 修正：此前 DuckDB 逐行 next() 计数，~14ns/行的绑定开销"
    )?;
    writeln!(
        f,
        "  曾使窄投影全扫一项虚高一个量级，修正后该行才是真实对比）。"
    )?;
    Ok(())
}

fn fmt(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut result = String::new();
    let len = bytes.len();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            result.push(',');
        }
        result.push(b as char);
    }
    result
}

// ════════════════════════════════════════════════════════════════
// main
// ════════════════════════════════════════════════════════════════

fn main() {
    let rows = micro_rows();
    let rounds = micro_rounds();
    let batch = micro_batch();
    let queries = micro_queries(rows);

    println!("═════════════════════════════════════════════════════════");
    println!(
        "  DuckDB 微基准对照（{} 行 micro 表，{} 轮中位数）",
        fmt(rows as u64),
        rounds
    );
    println!("  场景：点查/过滤/聚合/Top-K/范围扫/全扫");
    println!("═════════════════════════════════════════════════════════\n");

    // ── DuckDB 侧容器（无 duckdb-bench feature 时禁用）──
    #[cfg(feature = "duckdb-bench")]
    let mut conn_holder: Option<duckdb::Connection> = None;
    #[cfg(feature = "duckdb-bench")]
    let mut duck_load_secs = 0.0f64;

    // ── 加载：PKS 与 DuckDB 同批同源 ──
    // 顺序很关键：先测 DuckDB 无索引列，再建 ART 索引测 +idx 列。
    // 若先建索引，"无索引"列也会吃到索引红利，对照即失真。
    //
    // PKS 侧形态由 MICRO_PERSIST 控制（memory / persistent / persistent+reopen），
    // 用于把点查慢的根因钉死——见 build_pks 的注释。
    let persist = std::env::var("MICRO_PERSIST").ok();
    let persist_ref = persist.as_deref();
    #[cfg(feature = "duckdb-bench")]
    let (db, load_stats, load_secs, pks_mode) = {
        let conn = duckdb::Connection::open_in_memory().expect("duckdb open_in_memory");
        let t0 = Instant::now();
        conn.execute_batch(
            "CREATE TABLE micro (id BIGINT, cat BIGINT, val DOUBLE, ts BIGINT, name VARCHAR)",
        )
        .expect("duckdb CREATE micro");
        let mut duck_loader = |batch_rows: &[MicroRow]| {
            let mut app = conn.appender("micro").expect("duckdb appender");
            for r in batch_rows {
                let boxes: Vec<Box<dyn duckdb::ToSql>> = vec![
                    Box::new(r.id),
                    Box::new(r.cat),
                    Box::new(r.val),
                    Box::new(r.ts),
                    Box::new(r.name.clone()),
                ];
                let params: Vec<&dyn duckdb::ToSql> = boxes.iter().map(|b| &**b).collect();
                app.append_row(params.as_slice()).expect("duckdb append");
            }
            app.flush().expect("duckdb flush");
        };
        let (db, stats, secs, mode) = build_pks(persist_ref, rows, batch, &mut duck_loader);
        duck_load_secs = t0.elapsed().as_secs_f64();
        conn_holder = Some(conn);
        (db, stats, secs, mode)
    };
    #[cfg(not(feature = "duckdb-bench"))]
    let (db, load_stats, load_secs, pks_mode) = {
        let mut noop = |_: &[MicroRow]| {};
        build_pks(persist_ref, rows, batch, &mut noop)
    };

    for s in &load_stats {
        println!(
            "  PKS 加载（{}）{} {} 行 {:.1}s",
            pks_mode,
            s.table,
            fmt(s.rows as u64),
            s.secs
        );
    }
    #[cfg(feature = "duckdb-bench")]
    println!("  DuckDB 加载 {} 行 {:.1}s", fmt(rows as u64), duck_load_secs);
    #[cfg(not(feature = "duckdb-bench"))]
    println!("  （未启用 duckdb-bench feature，仅跑 PKS 侧）");

    // ── DuckDB ART 索引：必须在"无索引"测量之后建 ──
    // （测量顺序见 main 内注释：先 duckdb 无索引列 → 建索引 → duckdb+idx 列）

    // ── 查询：多轮取中位数 ──
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let ctx = PksSessionContext::new(&db);

    let mut pks_rounds: Vec<Vec<(String, f64, usize, Option<String>)>> = Vec::new();
    #[cfg(feature = "duckdb-bench")]
    let mut duck_rounds: Vec<Vec<(String, f64, usize, Option<String>)>> = Vec::new();

    if std::env::var("MICRO_WARMUP").is_ok() {
        println!("\n▶ [warmup] 预热轮（结果不计）...");
        let _ = run_pks_queries(&ctx, &rt, &queries);
        #[cfg(feature = "duckdb-bench")]
        if let Some(c) = conn_holder.as_ref() {
            let _ = run_duckdb_queries(c, &queries);
        }
    }

    // ① PKS 侧
    println!("\n▶ PKS 侧测量（{} 轮）...", rounds);
    for r in 1..=rounds {
        if rounds > 1 {
            println!("  [round {r}/{rounds}]");
        }
        pks_rounds.push(run_pks_queries(&ctx, &rt, &queries));
    }

    // ② DuckDB 无索引列（建索引之前！）
    #[cfg(feature = "duckdb-bench")]
    {
        let conn = conn_holder.as_ref().unwrap();
        println!("\n▶ DuckDB 无索引测量（{} 轮）...", rounds);
        let _ = run_duckdb_queries(conn, &queries); // warmup
        for r in 1..=rounds {
            if rounds > 1 {
                println!("  [round {r}/{rounds}]");
            }
            duck_rounds.push(run_duckdb_queries(conn, &queries));
        }
    }

    // ③ DuckDB ART 索引 + 复测
    #[cfg(feature = "duckdb-bench")]
    let duck_idx_med: Vec<(String, f64, usize, Option<String>)> = {
        let conn = conn_holder.as_ref().unwrap();
        let t0 = Instant::now();
        match conn.execute_batch("CREATE INDEX idx_micro_id ON micro(id)") {
            Ok(()) => println!("\n▶ DuckDB ART 索引 (id) 建立 {:.1}s", t0.elapsed().as_secs_f64()),
            Err(e) => println!("\n⚠️ DuckDB ART 索引建立失败（+idx 列将等于无索引列）: {e}"),
        }
        let mut rounds_v: Vec<Vec<(String, f64, usize, Option<String>)>> = Vec::new();
        let _ = run_duckdb_queries(conn, &queries); // warmup
        for r in 1..=rounds.max(3) {
            if rounds.max(3) > 1 {
                println!("  [idx round {r}/{}]", rounds.max(3));
            }
            rounds_v.push(run_duckdb_queries(conn, &queries));
        }
        let mut out = Vec::with_capacity(queries.len());
        for qi in 0..rounds_v[0].len() {
            let mut ms: Vec<f64> = rounds_v.iter().map(|rd| rd[qi].1).collect();
            out.push((
                rounds_v[0][qi].0.clone(),
                median(&mut ms),
                rounds_v[0][qi].2,
                rounds_v[0][qi].3.clone(),
            ));
        }
        out
    };

    // 中位数合并（PKS 与 DuckDB 无索引列）
    let n_q = queries.len();
    let mut pks_med: Vec<(String, f64, usize, Option<String>)> = Vec::with_capacity(n_q);
    for qi in 0..n_q {
        let mut ms: Vec<f64> = pks_rounds.iter().map(|rd| rd[qi].1).collect();
        pks_med.push((
            pks_rounds[0][qi].0.clone(),
            median(&mut ms),
            pks_rounds[0][qi].2,
            pks_rounds[0][qi].3.clone(),
        ));
    }

    #[cfg(feature = "duckdb-bench")]
    let duck_med: Vec<(String, f64, usize, Option<String>)> = {
        let mut out = Vec::with_capacity(n_q);
        for qi in 0..n_q {
            let mut ms: Vec<f64> = duck_rounds.iter().map(|rd| rd[qi].1).collect();
            out.push((
                duck_rounds[0][qi].0.clone(),
                median(&mut ms),
                duck_rounds[0][qi].2,
                duck_rounds[0][qi].3.clone(),
            ));
        }
        out
    };

    // ── 控制台摘要 ──
    println!("\n{:<34} {:>10} {:>10} {:>12}", "场景", "PKS(ms)", "DuckDB(ms)", "PKS/DuckDB");
    for i in 0..n_q {
        let (label, pms, _, _) = &pks_med[i];
        #[cfg(feature = "duckdb-bench")]
        let (_, dms_ref, _, _) = &duck_med[i];
        #[cfg(feature = "duckdb-bench")]
        let dms = *dms_ref;
        #[cfg(not(feature = "duckdb-bench"))]
        let dms = 0.0f64;
        let ratio = if dms > 0.0 {
            format!("{:.2}x", pms / dms)
        } else {
            "—".into()
        };
        println!("{:<34} {:>10.2} {:>10.2} {:>12}", label, pms, dms, ratio);
    }

    // ── 报告 ──
    let path = Path::new(REPORT_DIR).join("duckdb_micro_report.md");
    #[cfg(feature = "duckdb-bench")]
    let write_res = write_report(
        &path, rows, load_secs, rounds, pks_mode, &queries, &pks_med, &duck_med, &duck_idx_med,
    );
    #[cfg(not(feature = "duckdb-bench"))]
    let write_res = {
        // 无 duckdb-bench 时两列用空 Vec（报告里显示 "—"）
        let empty: Vec<(String, f64, usize, Option<String>)> = Vec::new();
        write_report(&path, rows, load_secs, rounds, pks_mode, &queries, &pks_med, &empty, &empty)
    };
    if let Err(e) = write_res {
        eprintln!("⚠️ 写报告失败：{e}");
    } else {
        println!("\n📄 报告已写入 {}", path.display());
    }
}
