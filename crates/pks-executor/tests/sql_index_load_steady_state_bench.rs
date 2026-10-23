//! plan61 P0.1 前置挂账（HANDOFF-2026-10-23 §二-A）：**真实稳态形态下索引落盘加载收益量化**。
//!
//! 背景：v4 报告（`sql_index_persist_cost_20261007_v4.md`）的数据形态是「20 万行全驻热区」
//! ⇒ recovery 键集超 `CORRECTION_RECONCILE_CAP=8192` ⇒ 加载分支被 CAP 前置整体放弃 ⇒
//! 盘加载退化为全量重建价（1.0x）。本 bench 构造**真实稳态形态**（大批量直列写 + 热区
//! 有界 + 两次 save 收缩 `.wal.old`），让加载路径真正生效，量化其收益。
//!
//! 形态构造（机制锚点见 plan61 §七 2026-10-07 条 / HANDOFF §六）：
//! - 数据装载走 `insert_many_binary`，每批 2 万行 ≥ `BULK_THRESHOLD=8192` ⇒ bulk 直列写，
//!   不经热区、不写 WAL（`pax_backend/backend_impl/write.rs` `insert_many_binary__shell`）；
//! - 追加 100 行小写 ⇒ 逐行 `insert_binary` ⇒ bitcask 热区 + `pax.wal`（真实键集规模）；
//! - `save()` 两次：第一次把全量写卷进 `.wal.old`，第二次轮转时删除上一代
//!   （`wal/group_commit_io.rs::maybe_rotate_file` 轮转前 `remove_file`）⇒ 恢复键集收缩到
//!   百级；`save()` 另含 flush bitcask + 强旋热区 + 写 `.pax` + WAL checkpoint
//!   （`pax_backend/backend_persist.rs`）。
//!
//! 为什么是独立测试文件而非现有 bench 的第二个 `#[test]`：`PKS_INDEX_CACHE_DIR` 是进程级
//! env，现有 bench 文件头声明「本文件仅此一个 #[test]，set_var 安全（无并发读者）」；集成
//! 测试每文件独立进程 ⇒ 本文件单测试，env 天然隔离、零并发污染（偏离交接建议，理由已在
//! 报告与 plan61 执行日志登记）。
//!
//! 口径：
//! - A 冷重建：删 `.idxcache` **和 `.idxdelta`**（P0.1 delta 追加层 c42eef455，交接未提，
//!   交叉验证补入——只删快照会让 delta 层残留污染冷重建语义）→ 全新 `SqlIndexStore`
//!   首探（全表扫 + 建倒排）；
//! - B 盘加载：缓存文件在位 → 全新 store 首探（四重校验 + 反序列化 + recovery 点查对账）。
//!
//! 验收门（交接 §二-A 原文）：形态断言 `index_recovery_keys("bench_persist").len() <= 8192`
//! （超帽如实报告并失败，不伪造）；两口径 probe 命中行数一致（语义等价）；报告出数。
//! 判读说明：加载分支若在四重校验处静默回退，耗时会与重建同级（比值≈1.0）——故本 bench
//! 输出「提速比 + 键集规模 + 缓存体积」三联数供判读，不臆断加载必快。
//!
//! 复现：`PKS_INDEX_PERSIST_BENCH_REPORT=<绝对路径> CARGO_TARGET_DIR=D:/pks-cache/pks-db/target \
//!       CARGO_BUILD_JOBS=4 cargo test -p pks-executor --test sql_index_load_steady_state_bench -- --nocapture`

use pks_common::entity::{EntityDef, FieldDef, FieldType, IndexKeyPart, IndexMeta};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_executor::sql_index::SqlIndexStore;
use pks_storage::pax_backend::PaxBackend;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const BULK_BATCHES: i64 = 10;
const BULK_BATCH_ROWS: i64 = 20_000;
const N: i64 = BULK_BATCHES * BULK_BATCH_ROWS; // 200_000
const HOT_ROWS: i64 = 100;
const ITERS: usize = 5;

fn idx_meta() -> IndexMeta {
    IndexMeta {
        name: "idx_status_ts".into(),
        table: "bench_persist".into(),
        keys: vec![
            IndexKeyPart::Column("status".into()),
            IndexKeyPart::Column("ts".into()),
        ],
        unique: false,
        include: vec![],
        predicate: None,
        using: None,
        with_options: HashMap::new(),
        concurrently: false,
    }
}

fn entity() -> EntityDef {
    EntityDef {
        table_name: "bench_persist".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "ts".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        indexes: [("idx_status_ts".to_string(), idx_meta())].into_iter().collect(),
        ..Default::default()
    }
}

fn filters_eq(ts: i64) -> HashMap<String, Value> {
    let mut f = HashMap::new();
    f.insert("status".to_string(), json!(1));
    f.insert("ts".to_string(), json!(ts));
    f
}



/// 删除索引落盘缓存全家族（`.idxcache` 快照 + `.idxdelta` 增量尾巴）。
///
/// delta 层是 P0.1 剩余半步（c42eef455，2026-10-08）：只删快照会留下增量尾巴，
/// 冷重建口径的「无盘缓存可用」前提就不成立。
fn purge_index_cache(dir: &std::path::Path) {
    for p in walk_files(dir) {
        if matches!(
            p.extension().and_then(|e| e.to_str()),
            Some("idxcache") | Some("idxdelta")
        ) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn find_index_cache(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    walk_files(dir)
        .into_iter()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("idxcache"))
}

fn walk_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk_files(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn sql_index_steady_state_load_gain() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let cache_dir = tmp.path().join("idxcache");
    // 安全性：本集成测试文件独立进程，且仅此一个 #[test]（本文件内无并发读者）。
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var("PKS_INDEX_CACHE_DIR", &cache_dir);
    }

    // —— 装载：稳态形态构造（一次性，不计时）——
    let backend = Arc::new(PaxBackend::open_path(&data_dir).expect("open_path（带 WAL）"));
    let storage: Arc<dyn StorageBackend> = backend.clone();
    storage.create_table(&entity()).expect("create_table");

    // 1) 10 批 × 2 万行：每批 ≥ BULK_THRESHOLD(8192) ⇒ bulk 直列写，不经热区、不写 WAL。
    for b in 0..BULK_BATCHES {
        let base = b * BULK_BATCH_ROWS;
        let mut owned: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(BULK_BATCH_ROWS as usize);
        for i in base..base + BULK_BATCH_ROWS {
            let status = if i % 10 == 0 { 1 } else { (i % 7) + 2 };
            owned.push((
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::I64(status),
                    CompactValue::I64(i),
                ],
            ));
        }
        let refs: Vec<(i64, &[CompactValue])> =
            owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        storage
            .insert_many_binary("bench_persist", &refs)
            .expect("bulk insert_many_binary");
    }

    // 2) 追加 100 行小写：< BULK_THRESHOLD ⇒ 逐行 insert_binary ⇒ 热区 + pax.wal（真实键集）。
    for i in N..N + HOT_ROWS {
        storage
            .insert_binary(
                "bench_persist",
                i,
                &[
                    CompactValue::I64(i),
                    CompactValue::I64(1),
                    CompactValue::I64(i),
                ],
            )
            .expect("hot insert_binary");
    }

    // 3) save 两次：第一次把全量写卷进 .wal.old；第二次轮转删上一代 ⇒ 恢复键集收缩。
    backend.save(&data_dir).expect("save #1");
    backend.save(&data_dir).expect("save #2");

    // —— 形态证明（交接验收门）：恢复键集须收进 CAP，否则加载分支不生效 ——
    let recovery_keys = backend
        .index_recovery_keys("bench_persist")
        .expect("index_recovery_keys");
    let recovery_len = recovery_keys.len();
    println!(
        "恢复键集: {recovery_len} 行（CAP=8192，加载分支{}）",
        if recovery_len <= 8192 { "生效" } else { "被前置放弃" }
    );
    assert!(
        recovery_len <= 8192,
        "稳态形态未达成：恢复键集 {recovery_len} > CAP 8192 —— 两次 save 的 .wal.old 收缩未生效。\
         如实报告并停止（不伪造加载收益）"
    );

    let ent = entity();

    // 预热 probe：首次 build 后自动 persist 落盘（快照 + 空 delta）。
    {
        let store = SqlIndexStore::new();
        let rows = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("warm probe")
            .expect("应命中索引");
        assert_eq!(rows.len(), 1, "预热探针命中行数");
    }

    // —— 口径 A：冷重建（删快照 + delta 尾巴 → 全新 store 首探）——
    let mut rebuild_ms = f64::MAX;
    let mut rebuild_hits = 0;
    for _ in 0..ITERS {
        purge_index_cache(&cache_dir);
        let store = SqlIndexStore::new();
        let t = Instant::now();
        let rows = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("probe")
            .expect("应命中");
        let dt = t.elapsed().as_secs_f64() * 1e3;
        rebuild_hits = rows.len();
        rebuild_ms = rebuild_ms.min(dt);
    }
    assert_eq!(rebuild_hits, 1, "冷重建口径命中行数须一致");

    // 重新生成盘缓存（A 循环已删），并记录落盘体积。
    {
        let store = SqlIndexStore::new();
        let _ = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("warm rebuild")
            .expect("应命中");
    }
    let cache_file = find_index_cache(&cache_dir).expect("应存在 .idxcache 落盘文件");
    let cache_size = cache_file.metadata().expect("cache metadata").len();

    // 加载路径证据（比交接原设计更硬）：恢复键集为 0 ⇒ 对账不动键（corrected=false）
    // ⇒ 加载分支不重写快照；而重建分支必定 persist 重写快照（tmp+rename ⇒ mtime 前进）。
    // 故口径 B 首探后 mtime 不变 = 真走了加载；变 = 四重校验静默回退重建（计时不可信）。
    let cache_mtime_before = cache_file
        .metadata()
        .expect("cache metadata")
        .modified()
        .expect("cache mtime");

    // —— 口径 B：盘加载（缓存文件在位，全新 store 首探）——
    let mut load_ms = f64::MAX;
    let mut load_hits = 0;
    let mut load_rewrote_cache = false;
    for iter in 0..ITERS {
        let store = SqlIndexStore::new();
        let t = Instant::now();
        let rows = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("probe")
            .expect("应命中");
        let dt = t.elapsed().as_secs_f64() * 1e3;
        load_hits = rows.len();
        load_ms = load_ms.min(dt);
        if iter == 0 {
            let after = cache_file
                .metadata()
                .expect("cache metadata")
                .modified()
                .expect("cache mtime");
            load_rewrote_cache = after != cache_mtime_before;
        }
    }
    assert_eq!(
        load_hits, rebuild_hits,
        "两口径 probe 命中行数须一致（语义等价）"
    );
    assert!(
        !load_rewrote_cache,
        "口径 B 首探重写了快照（mtime 前进）⇒ 加载分支回退重建，测得的是重建价"
    );

    // 语义等价双探针（复合索引要求**全部键列**出现在 filters 中才算 usable，
    // 见 `probe_projected` 的 usable 判定——单键 status=1 不走索引返回 None）：
    // - ts=100：直列写行（i%10==0 ⇒ status=1）；
    // - ts=N+50：热区追加行（status=1，验证快照/恢复对账把热区写纳入索引）。
    let probes = [100i64, N + 50];
    let probe_hits = |store: &SqlIndexStore| -> Vec<usize> {
        probes
            .iter()
            .map(|ts| {
                store
                    .probe("bench_persist", &filters_eq(*ts), &storage, &ent)
                    .expect("probe")
                    .expect("应命中索引")
                    .len()
            })
            .collect()
    };
    purge_index_cache(&cache_dir);
    let hits_rebuild = probe_hits(&SqlIndexStore::new());
    let hits_load = probe_hits(&SqlIndexStore::new());
    assert_eq!(hits_rebuild, vec![1, 1], "重建口径双探针命中");
    assert_eq!(hits_load, hits_rebuild, "加载口径双探针命中须一致（语义等价）");

    println!("===== plan61 P0.1 稳态加载收益（N={N} 直列 + {HOT_ROWS} 热区，复合索引 2 列）=====");
    println!("恢复键集规模               : {recovery_len} 行（CAP=8192）");
    println!("冷重建（全表扫+建倒排）     : {rebuild_ms:.1} ms");
    println!(
        "盘加载（校验+反序列化+对账）: {load_ms:.1} ms（提速 {:.2}x）",
        rebuild_ms / load_ms
    );
    println!("缓存快照体积               : {:.2} MB", cache_size as f64 / 1e6);
    println!(
        "加载路径证据               : 口径 B 首探{}快照（mtime 不变=真加载）",
        if load_rewrote_cache { "重写了" } else { "未重写" }
    );

    if let Ok(path) = std::env::var("PKS_INDEX_PERSIST_BENCH_REPORT") {
        use std::io::Write;
        let mut f = std::fs::File::create(&path).expect("create report");
        let _ = writeln!(
            f,
            "# plan61 P0.1 稳态索引加载收益（N={N} 直列 + {HOT_ROWS} 热区，{ITERS} 轮取最优）\n\n\
             | 口径 | 耗时 |\n|---|---|\n\
             | 恢复键集规模（形态证明） | {recovery_len} 行（CAP=8192） |\n\
             | 冷重建（全表扫+建倒排） | {rebuild_ms:.1} ms |\n\
             | 盘加载（四重校验+反序列化+点查对账） | {load_ms:.1} ms（提速 {:.2}x） |\n\
             | 缓存快照体积 | {:.2} MB |\n\
             | 双探针命中（重建/加载，ts=100 与 ts=N+50） | {hits_rebuild:?}/{hits_load:?} |\n\
             | 加载路径证据（快照 mtime） | {} |\n\n\
             形态：10 批×20,000 行走 `insert_many_binary`（≥8192 ⇒ bulk 直列写，不经热区不写 WAL）；\n\
             追加 100 行小写落热区；`save()` 两次收缩 `.wal.old`。冷重建口径删 `.idxcache`+`.idxdelta`。\n\n\
             判读：恢复键集 0 ⇒ 对账不动键（corrected=false）⇒ 加载分支不重写快照；重建分支必 persist\n\
             重写快照。故快照 mtime 不变即证明口径 B 真走加载（回退重建会在首探时重写快照）。\n\
             delta 追加层（c42eef455）已生效，盘加载口径含 delta 重放。\n\n\
             复现：PKS_INDEX_PERSIST_BENCH_REPORT=<path> CARGO_TARGET_DIR=D:/pks-cache/pks-db/target \
             CARGO_BUILD_JOBS=4 cargo test -p pks-executor --test sql_index_load_steady_state_bench -- --nocapture\n",
            rebuild_ms / load_ms,
            cache_size as f64 / 1e6,
            if load_rewrote_cache {
                "首探重写了快照（回退重建，计时不可信）"
            } else {
                "首探未重写快照（真走加载）"
            },
        );
        println!("报告已写：{path}");
    }
}
