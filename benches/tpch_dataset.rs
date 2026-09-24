//! plan36 S1a：TPC-H 数据集物化器（include! 进 tpch_bench.rs，共享其私有项）。
//!
//! 一次物化终身复用：8 表流式生成 → PaxStreamTableWriter 逐块落盘
//! （内存界 = 单块，与 SF 无关）→ marker 指纹落盘。基准轮命中指纹即跳过
//! 生成直接进查询期（夜间循环每轮省 85 分钟生成税）。
//!
//! 目录布局（TPCH_DATA_DIR，默认 benches/tpch_data/，.gitignore 已排除）：
//! ```text
//! <data_dir>/<TPCH_SF>/
//!   ├── marker.json          指纹：生成器版本+SF+算法+各表行数
//!   ├── nation.pax / .pax.idx …（8 表，Zstd）
//!   └── schemas/*.json       引擎 create_table 交接（open_path 对称读取）
//! ```
//!
//! 数据口径铁律：**8 表全部走流式 emit 生成器**——`gen_X_stream` 逐行回调，
//! RNG 调用序列与 json! 字段求值顺序逐位复刻自原 `gen_X_rows` Vec 版（同种子
//! 产出逐位相同），只是值的落点从 collect 换成 push_row。**绝不在物化路径
//! 调用原 Vec 版生成函数**——SF=3 的 orders 45M 行整表 Vec ≈ 30GB+，会直接
//! 破坏"内存界 = 单块"的不变式（这正是本模块存在的意义）。
//!
//! 物化原子性：写 `<dir>.tmp` 临时目录，全部成功后 rename 换入；失败残留
//! tmp 目录不影响旧数据集。

use super::*; // 父模块（tpch_bench.rs）私有项：Lcg/常量/entity/行数 helpers/LineitemGen
use serde_json::json;
use pks_db::engine::PksDbBuilder;
use pks_db::storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_db::storage::pax_backend::utils::CompressionAlgo;

/// 生成器指纹版本——**改生成逻辑/RNG/字段必须 bump**，旧数据集自动失效重物化。
// v2（2026-08-28）：日期列 String→Date32（i64 日序数，plan36 §11.4 Q21 修复），
// 旧数据集全部指纹失效自动重物化。
// v3（2026-09-23）：**写侧帧格式世代纳入指纹**。九期 DEC128 zone scale 修复
// （3d081bbc）改了 zone 帧写法但版本停在 v2——旧帧数据集（9/19 落盘）永远
// "指纹命中"继续被当新帧用，SF=10 Q18 读出 ×100 错值被值对拍门禁抓包
// （BATCH-15 十一期）。教训：**改磁盘帧格式 = 改生成逻辑**，同 bump。
const DATASET_GEN_VERSION: u32 = 3;

/// marker.json 的指纹结构
#[derive(serde::Serialize, serde::Deserialize)]
struct DatasetMarker {
    gen_version: u32,
    tpch_sf: u64,
    codec: String,
    /// 8 表 (表名, 行数)——行数由 TPCH_SF 决定，一并钉进指纹
    tables: Vec<(String, u64)>,
}

fn dataset_root() -> std::path::PathBuf {
    std::env::var("TPCH_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("benches/tpch_data"))
}

/// A/B 压缩档位（plan36 §11.10）：**lz4 为默认档**（2026-08-29 扶正：SF=300
/// 终验 22✓ -30%、磁盘零代价）；TPCH_CODEC=zstd 可切回对照档。目录约定：
/// 默认 lz4 落 {sf}/，zstd 档落 {sf}_zstd/，互不覆盖。
fn codec_pair() -> (&'static str, CompressionAlgo) {
    match std::env::var("TPCH_CODEC").as_deref() {
        Ok("zstd") => ("zstd", CompressionAlgo::Zstd),
        _ => ("lz4", CompressionAlgo::Lz4),
    }
}

fn dataset_dir(sf: u64) -> std::path::PathBuf {
    let (codec, _) = codec_pair();
    let suffix = if codec == "lz4" {
        String::new()
    } else {
        format!("_{codec}")
    };
    // TPCH_CLUSTER=1：lineitem 按 l_shipdate 聚类的实验桶（BATCH-15 二十期），
    // 桶名加 c 后缀与随机桶互不覆盖——zone map 剪枝收益的 A/B 口径分离。
    let cluster_suffix = if cluster_enabled() { "c" } else { "" };
    dataset_root().join(format!("{sf}{suffix}{cluster_suffix}"))
}

/// 二十期：聚类物化开关（环境变量 TPCH_CLUSTER）。开 = lineitem 全量行
/// 按 l_shipdate 稳定排序后落盘——块级 zone map 随行序收紧（TPC-H 日期
/// 窗口谓词可剪块）；关 = 原随机行序（对照口径）。仅 bench 数据侧实验，
/// 不动 writer/引擎（收益坐实后再裁决是否进 flush 产品路径）。
pub fn cluster_enabled() -> bool {
    std::env::var("TPCH_CLUSTER").is_ok()
}

/// 指纹是否命中（数据集可复用）。任何字段不匹配 → 重物化。
fn dataset_marker_matches(dir: &std::path::Path, expected: &DatasetMarker) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("marker.json")) else {
        return false;
    };
    match serde_json::from_str::<DatasetMarker>(&text) {
        Ok(found) => {
            found.gen_version == expected.gen_version
                && found.tpch_sf == expected.tpch_sf
                && found.codec == expected.codec
                && found.tables == expected.tables
        }
        Err(_) => false,
    }
}

// ── 8 表流式生成器（RNG 序列逐位复刻 Vec 版，逐行 emit）─────────────────

pub(crate) type Emit<'a> = &'a mut dyn FnMut(i64, serde_json::Value);

pub(crate) fn gen_nation_stream(emit: Emit) {
    let mut rng = Lcg::new(42);
    for i in 0..nation_rows() as i64 {
        emit(i, json!({
            "n_nationkey": i,
            "n_name": NATIONS[i as usize],
            "n_regionkey": rng.range(REGIONS.len() as u64) as i64,
            "n_comment": format!("comment for nation {}", i),
        }));
    }
}

pub(crate) fn gen_region_stream(emit: Emit) {
    for i in 0..region_rows() as i64 {
        emit(i, json!({
            "r_regionkey": i,
            "r_name": REGIONS[i as usize],
            "r_comment": format!("comment for region {}", i),
        }));
    }
}

pub(crate) fn gen_supplier_stream(emit: Emit) {
    let mut rng = Lcg::new(100);
    let n_nations = nation_rows();
    for i in 0..supplier_rows() as i64 {
        emit(i, json!({
            "s_suppkey": i,
            "s_name": format!("Supplier#{:09}", i),
            "s_address": format!("Address_{i}_{:05}", rng.range(99999)),
            "s_nationkey": rng.range(n_nations as u64) as i64,
            "s_phone": format!("{}-{}-{}", 10 + rng.range(89), 100 + rng.range(899), 1000 + rng.range(8999)),
            "s_acctbal": rng.decimal_str(),
            "s_comment": format!("supplier comment {}", i),
        }));
    }
}

pub(crate) fn gen_customer_stream(emit: Emit) {
    let mut rng = Lcg::new(200);
    let n_nations = nation_rows();
    for i in 0..customer_rows() as i64 {
        emit(i, json!({
            "c_custkey": i,
            "c_name": format!("Customer#{:09}", i),
            "c_address": format!("CAddress_{i}_{:05}", rng.range(99999)),
            "c_nationkey": rng.range(n_nations as u64) as i64,
            "c_phone": format!("{}-{}-{}", 10 + rng.range(89), 100 + rng.range(899), 1000 + rng.range(8999)),
            "c_acctbal": rng.decimal_str(),
            "c_mktsegment": MKT_SEGMENTS[rng.range(MKT_SEGMENTS.len() as u64) as usize],
            "c_comment": format!("customer comment {}", i),
        }));
    }
}

pub(crate) fn gen_part_stream(emit: Emit) {
    let mut rng = Lcg::new(300);
    for i in 0..part_rows() as i64 {
        emit(i, json!({
            "p_partkey": i,
            "p_name": format!("Part_{i}_{:05}", rng.range(99999)),
            "p_mfgr": format!("Manufacturer#{:05}", rng.range(5)),
            "p_brand": format!("Brand#{:02}", rng.range(10)),
            "p_type": format!("Type_{i}"),
            "p_size": 1 + rng.range(50) as i64,
            "p_container": format!("Container_{:02}", rng.range(5)),
            "p_retailprice": rng.decimal_str(),
            "p_comment": format!("part comment {}", i),
        }));
    }
}

pub(crate) fn gen_partsupp_stream(emit: Emit) {
    let mut rng = Lcg::new(400);
    let n_supp = supplier_rows();
    for i in 0..partsupp_rows() as i64 {
        let partkey = i / 4; // 4 suppliers per part
        emit(i, json!({
            "ps_pk": i,
            "ps_partkey": partkey,
            "ps_suppkey": rng.range(n_supp as u64) as i64,
            "ps_availqty": 1000 + rng.range(9000) as i64,
            "ps_supplycost": rng.decimal_str(),
            "ps_comment": format!("ps comment {}", i),
        }));
    }
}

pub(crate) fn gen_orders_stream(emit: Emit) {
    let mut rng = Lcg::new(500);
    let n_cust = customer_rows();
    for i in 0..orders_rows() as i64 {
        let status = match rng.range(3) {
            0 => "O",
            1 => "F",
            _ => "P",
        };
        let year = 1992 + rng.range(4);
        let month = 1 + rng.range(12);
        let day = 1 + rng.range(28);
        emit(i, json!({
            "o_orderkey": i,
            "o_custkey": rng.range(n_cust as u64) as i64,
            "o_orderstatus": status,
            "o_totalprice": rng.decimal_str(),
            "o_orderdate": date_to_days(year as i64, month as i64, day as i64), // Date32 日序数（plan36 §11.4）
            "o_orderpriority": format!("PRIORITY-{}", rng.range(5)),
            "o_clerk": format!("Clerk#{:09}", rng.range(1000)),
            "o_shippriority": rng.range(3) as i64,
            "o_comment": format!("order comment {}", i),
        }));
    }
}

pub(crate) fn gen_lineitem_stream(emit: Emit) {
    // LineitemGen 本身就是行级状态机（tpch_bench.rs:713），直接消费
    let mut it = LineitemGen::new();
    if !cluster_enabled() {
        while let Some(row) = it.next_row() {
            let pk = row.get("l_pk").and_then(|v| v.as_i64()).unwrap_or(0);
            emit(pk, row);
        }
        return;
    }
    // 二十期：聚类物化——全量行缓冲后按 l_shipdate 稳定排序再 emit。
    // 行内容/pk/行数零变化（仅行序变），SF=10 600 万行峰值内存 ~6-8GB
    //（JSON 行 × 6M，机器 47GB 过内存门）；排序键 = shipdate 天数，
    // 同日多行保持原相对序（稳定排序 = pk 在同日内仍递增，可读性/调试性）。
    let mut rows: Vec<(i64, serde_json::Value)> = Vec::new();
    while let Some(row) = it.next_row() {
        let pk = row.get("l_pk").and_then(|v| v.as_i64()).unwrap_or(0);
        rows.push((pk, row));
    }
    println!("    聚类：{} 行按 l_shipdate 排序中...", rows.len());
    let sort_start = std::time::Instant::now();
    rows.sort_by(|a, b| {
        let sd = |r: &serde_json::Value| {
            r.get("l_shipdate").and_then(|v| v.as_i64()).unwrap_or(0)
        };
        sd(&a.1).cmp(&sd(&b.1))
    });
    println!("    排序完成（{:.1}s）", sort_start.elapsed().as_secs_f64());
    for (pk, row) in rows {
        emit(pk, row);
    }
}

// ── 物化主流程 ─────────────────────────────────────────────────────────

/// 指纹用的表清单（纯行数计算，无生成器——ensure 快速路径零开销）
fn marker_tables() -> Vec<(String, u64)> {
    vec![
        ("nation".to_string(), nation_rows() as u64),
        ("region".to_string(), region_rows() as u64),
        ("supplier".to_string(), supplier_rows() as u64),
        ("customer".to_string(), customer_rows() as u64),
        ("part".to_string(), part_rows() as u64),
        ("partsupp".to_string(), partsupp_rows() as u64),
        ("orders".to_string(), orders_rows() as u64),
        ("lineitem".to_string(), lineitem_rows() as u64),
    ]
}

/// 物化数据集（8 表流式落盘 + schemas 交接 + marker 指纹收尾）。
///
/// schemas 交接：先 `PksDbBuilder::persistent(dir)` 开库 create_table ×8——
/// 引擎写 schemas/*.json（open_path 对称读取，缺这步 open 即炸）——库随
/// 作用域结束 drop（无 WAL 写入，无需 save）。
///
/// 直写 final_dir、不走「tmp + 原子 rename」：交接库的 drop 链存在目录
/// 句柄迟滞——SF=0.01 实测物化完成后 6 次 rename 全 Access Denied，文件
/// 句柄全部 free 而目录句柄钉到进程退出（交接库后台组件持 storage Arc
/// 的存活期长于主流程；修引擎 drop 链超出 plan36 范围）。原子性改由
/// marker 承担：marker 最后落盘，崩溃中断 = 指纹不匹配 = 下轮重物化，
/// 正确性等价；代价仅是崩溃后旧数据集不保（基准为单进程串行夜间作业，
/// 可接受）。
pub fn materialize_dataset(sf: u64) -> std::io::Result<std::path::PathBuf> {
    let final_dir = dataset_dir(sf);
    if final_dir.exists() {
        std::fs::remove_dir_all(&final_dir)?;
    }
    std::fs::create_dir_all(&final_dir)?;
    // 旧版 tmp+rename 方案的残留（{sf}.tmp / {sf}.staging*）：来自已退出
    // 的上轮进程，句柄已释放，best-effort 清掉；清不动也不影响正确性
    // （指纹只认 final_dir 内的 marker）。
    if let Ok(entries) = std::fs::read_dir(dataset_root()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == format!("{sf}.tmp") || name.starts_with(&format!("{sf}.staging")) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    // (表名, 行数, entity, 流式生成器)
    let mut specs: Vec<(&str, u64, pks_db::entity::EntityDef, fn(Emit))> = vec![
        ("nation", nation_rows() as u64, nation_entity(), gen_nation_stream),
        ("region", region_rows() as u64, region_entity(), gen_region_stream),
        ("supplier", supplier_rows() as u64, supplier_entity(), gen_supplier_stream),
        ("customer", customer_rows() as u64, customer_entity(), gen_customer_stream),
        ("part", part_rows() as u64, part_entity(), gen_part_stream),
        ("partsupp", partsupp_rows() as u64, partsupp_entity(), gen_partsupp_stream),
        ("orders", orders_rows() as u64, orders_entity(), gen_orders_stream),
        ("lineitem", lineitem_rows() as u64, lineitem_entity(), gen_lineitem_stream),
    ];

    // schemas 交接：引擎写 schemas/*.json。
    // entity 回读是关键：create_table 会自动注入系统列（_pks_uid/_pks_owner），
    // schema 与 .pax 数据块必须同列数——eager 读侧按 schema 列数跳字段名表，
    // 物化侧若用原始 8 列 entity 写文件，open 时列数错位 → field name
    // truncated（SF=0.01 实测）。所以物化 writer 一律用库回读的 entity
    //（含系统列），push_row 对缺失字段补 Null 的语义顺带覆盖系统列。
    {
        let db = PksDbBuilder::persistent(&final_dir)
            .with_engine("pax")
            .build()
            .expect("persistent db for schemas");
        for (_, _, entity, _) in &specs {
            db.create_table(entity.clone())
                .expect("create_table for schemas");
        }
        for spec in specs.iter_mut() {
            spec.2 = db
                .get_entity(spec.0)
                .expect("回读注入系统列后的 entity");
        }
    }

    let mut total_bytes = 0u64;
    let (_, codec_algo) = codec_pair();
    for (name, rows, entity, row_gen) in specs {
        let pax_path = final_dir.join(format!("{name}.pax"));
        println!("  ▶ 物化 {name}（{rows} 行）...");
        let start = std::time::Instant::now();
        let mut writer =
            PaxStreamTableWriter::create(&pax_path, &entity, rows, codec_algo, true)?;
        row_gen(&mut |key, row| {
            writer.push_row(key, row).expect("push_row 失败——磁盘满？");
        });
        let blocks = writer.finish()?;
        let bytes = std::fs::metadata(&pax_path)?.len();
        total_bytes += bytes;
        println!(
            "    {blocks} 块，{:.1} MB，{:.1}s",
            bytes as f64 / 1e6,
            start.elapsed().as_secs_f64()
        );
    }

    // marker 最后落盘 = 有效性门（见函数头注释：无 rename，指纹承担原子性）
    let marker = DatasetMarker {
        gen_version: DATASET_GEN_VERSION,
        tpch_sf: sf,
        codec: codec_pair().0.into(),
        tables: marker_tables(),
    };
    std::fs::write(
        final_dir.join("marker.json"),
        serde_json::to_string_pretty(&marker).unwrap(),
    )?;
    println!(
        "★ 数据集物化完成：{}（共 {:.2} GB）",
        final_dir.display(),
        total_bytes as f64 / 1e9
    );
    Ok(final_dir)
}

/// 取就绪数据集目录：指纹命中 → 直接返回；否则先物化。
pub fn ensure_dataset(sf: u64) -> std::io::Result<std::path::PathBuf> {
    let dir = dataset_dir(sf);
    let expected = DatasetMarker {
        gen_version: DATASET_GEN_VERSION,
        tpch_sf: sf,
        codec: codec_pair().0.into(),
        tables: marker_tables(),
    };
    if dataset_marker_matches(&dir, &expected) {
        println!("★ 数据集指纹命中，跳过生成：{}", dir.display());
        Ok(dir)
    } else {
        materialize_dataset(sf)
    }
}

/// plan36 S3：溢写目录默认位置（数据集根下 spill/，同盘 F: 须留足空间）。
pub fn dataset_spill_dir() -> std::path::PathBuf {
    dataset_root().join("spill")
}

/// plan36 S3：FairSpillPool + DiskManager 的 DataFusion RuntimeEnv。
///
/// 池封顶 `budget_mb`；溢写目录固定 `dataset_spill_dir()`（调用方已建）。
/// target_partitions 默认交给 DataFusion（=CPU 核数）。
pub fn datafusion_fair_spill_runtime(
    budget_mb: usize,
) -> datafusion::execution::runtime_env::RuntimeEnv {
    use std::sync::Arc;
    use datafusion::execution::memory_pool::FairSpillPool;
    use datafusion::execution::runtime_env::RuntimeEnvBuilder;
    // DF54 builder 风格：池封顶 + 溢写根目录固定在数据集同盘（夜间基准的
    // 溢写空间预算可控；系统临时区不可控）
    RuntimeEnvBuilder::new()
        .with_memory_pool(Arc::new(FairSpillPool::new(budget_mb * 1024 * 1024)))
        .with_disk_manager_builder(
            datafusion::execution::disk_manager::DiskManagerBuilder::default()
                .with_mode(datafusion::execution::disk_manager::DiskManagerMode::Directories(
                    vec![dataset_spill_dir()],
                )),
        )
        .build()
        .expect("RuntimeEnv 构建")
}
