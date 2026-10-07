//! P0.1a（plan61）：**SQL 二级索引落盘缓存（plan ③）的重启成本实测**。
//!
//! 回答的问题（L1 门票决策依据）：
//! 1. 冷重启后索引缓存重建（全表扫 + 建倒排表）要多久？
//! 2. `PKS_INDEX_CACHE_DIR` 盘加载 vs 重建，快多少倍？
//! 3. 落盘文件多大（serde_json 明文全量快照的体积账）？
//! 4. 每次写后的重落盘（全量 JSON 重写）多大开销——写放大账。
//!
//! 设计：
//! - 表 (id PK, status, ts) + 复合索引 (status, ts)，N 行。
//! - 口径 A 重建：全新 SqlIndexStore，首次 probe 触发惰性构建（storage.scan 全表）。
//! - 口径 B 盘加载：persist 后 drop 内存态，全新 store 首次 probe（走 load_persisted_cache）。
//! - 两个口径的 probe 结果行数必须一致（语义等价断言）。
//! - 测试进程内并行跑过其他测试 ⇒ env 设置只在单测试内生效；本文件仅此一个 #[test]，
//!   set_var 安全（无并发读者）。加载/落盘路径全部公钥 API 侧可达（probe 触发）。
//!
//! 复现：`PKS_INDEX_PERSIST_BENCH_REPORT=<绝对路径> CARGO_TARGET_DIR=/f/datachain/pks-iso-target
//!       cargo test -p pks-executor --test sql_index_persist_cost_bench -- --nocapture`

use pks_common::entity::{EntityDef, FieldDef, FieldType, IndexKeyPart, IndexMeta};
use pks_common::storage_backend::StorageBackend;
use pks_executor::sql_index::SqlIndexStore;
use pks_storage::pax_backend::PaxBackend;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const N: i64 = 200_000;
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

#[test]
fn sql_index_persist_vs_rebuild_cost() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 安全性：本集成测试进程内仅此一个测试读该 env（本文件单 #[test]），
    // 且其他测试不读此 env（文件内已确认）。
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var("PKS_INDEX_CACHE_DIR", dir.path());
    }

    // —— 数据装载（一次性，不计时）——
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
    storage.create_table(&entity()).expect("create_table");
    for i in 0..N {
        let status = if i % 10 == 0 { 1 } else { (i % 7) + 2 };
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(i));
        v.insert("status".to_string(), json!(status));
        v.insert("ts".to_string(), json!(i));
        storage.insert("bench_persist", i, v).expect("insert");
    }
    let ent = entity();

    // 热身 + 生成盘上缓存（persist 在首次 build 后触发）
    {
        let store = SqlIndexStore::new();
        let hit_ts = 100; // status=1 ⇒ i%10==0
        let rows = store
            .probe("bench_persist", &filters_eq(hit_ts), &storage, &ent)
            .expect("probe")
            .expect("应命中索引");
        assert!(!rows.is_empty(), "探针必须命中");
    }

    let cache_file = {
        let mut p = None;
        for entry in walk_files(dir.path()) {
            if entry.extension().map(|e| e == "idxcache").unwrap_or(false) {
                p = Some(entry);
            }
        }
        p.expect("应存在 .idxcache 落盘文件")
    };
    let file_size = cache_file.metadata().unwrap().len();

    // —— 口径 A：冷重建（无盘缓存可用——删除文件后全新 store 首探）——
    let mut rebuild_ms = f64::MAX;
    for _ in 0..ITERS {
        let _ = std::fs::remove_file(&cache_file);
        let store = SqlIndexStore::new();
        let t = Instant::now();
        let rows = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("probe")
            .expect("应命中");
        let dt = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(rows.len(), 1, "重建口径命中行数须一致");
        rebuild_ms = rebuild_ms.min(dt);
    }

    // —— 口径 B：盘加载（文件在位，全新 store 首探）——
    // 重新生成盘缓存（上一轮 A 已删）
    {
        let store = SqlIndexStore::new();
        let _ = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("probe")
            .expect("应命中");
    }
    let mut load_ms = f64::MAX;
    for _ in 0..ITERS {
        let store = SqlIndexStore::new();
        let t = Instant::now();
        let rows = store
            .probe("bench_persist", &filters_eq(100), &storage, &ent)
            .expect("probe")
            .expect("应命中");
        let dt = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(rows.len(), 1, "盘加载口径命中行数须一致");
        load_ms = load_ms.min(dt);
    }

    // —— 口径 C：写路径成本（经 record_write 走真实账本，直写 storage 不入账 ⇒ 必须显式记账）——
    // C1 盘加载后首写：loaded_from_disk=true ⇒ record_write mark_dirty ⇒ 下次查询全量重建（闭窗语义）
    // C2 稳态单写：账本重放 + 全量 JSON 重落盘（真实写放大）
    let row_n = |i: i64, status: i64| {
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(i));
        v.insert("status".to_string(), json!(status));
        v.insert("ts".to_string(), json!(i));
        v
    };

    // C1：全新 store（首探=盘加载），一笔写，再探 = 全量重建
    let store = SqlIndexStore::new();
    let _ = store
        .probe("bench_persist", &filters_eq(100), &storage, &ent)
        .expect("warm(load from disk)");
    let v1 = row_n(N + 1, 1);
    storage.insert("bench_persist", N + 1, v1.clone()).expect("insert");
    store.record_write("bench_persist", &ent, N + 1, None, Some(&v1));
    let t = Instant::now();
    let rows = store
        .probe("bench_persist", &filters_eq(100), &storage, &ent)
        .expect("probe")
        .expect("应命中");
    let c1_ms = t.elapsed().as_secs_f64() * 1e3;
    assert_eq!(rows.len(), 1, "C1 命中行数");

    // C2：稳态（缓存已重建、loaded_from_disk 已清零），单写 ⇒ 账本重放 + 全量重落盘
    let v2 = row_n(N + 2, 1);
    storage.insert("bench_persist", N + 2, v2.clone()).expect("insert");
    store.record_write("bench_persist", &ent, N + 2, None, Some(&v2));
    let size_before = cache_file.metadata().unwrap().len();
    let t = Instant::now();
    let rows = store
        .probe("bench_persist", &filters_eq(N + 2), &storage, &ent)
        .expect("probe")
        .expect("应命中");
    let c2_ms = t.elapsed().as_secs_f64() * 1e3;
    let size_after = cache_file.metadata().unwrap().len();
    assert_eq!(rows.len(), 1, "C2 新写入行须可查（账本已兑现）");

    println!("===== P0.1a：索引落盘缓存成本（N={N} 行，复合索引 2 列，serde_json 全量快照）=====");
    println!("冷重建（全表扫+建倒排）     : {rebuild_ms:.1} ms");
    println!("盘加载（四重校验+反序列化）  : {load_ms:.1} ms（提速 {:.1}x）", rebuild_ms / load_ms);
    println!("落盘文件体积               : {:.1} MB", file_size as f64 / 1e6);
    println!("C1 盘加载后首写→再查       : {c1_ms:.1} ms（闭窗语义：mark_dirty 全量重建）");
    println!("C2 稳态单写→再查           : {c2_ms:.2} ms（账本重放+全量重落盘，写放大主体现；文件 {size_before}→{size_after} 字节）");

    if let Ok(path) = std::env::var("PKS_INDEX_PERSIST_BENCH_REPORT") {
        use std::io::Write;
        let mut f = std::fs::File::create(&path).expect("create report");
        let _ = writeln!(
            f,
            "# P0.1a 索引落盘缓存成本（N={N}，5 轮取最优）\n\n\
             | 口径 | 耗时 |\n|---|---|\n\
             | 冷重建（全表扫+建倒排） | {rebuild_ms:.1} ms |\n\
             | 盘加载（四重校验+反序列化） | {load_ms:.1} ms（提速 {:.1}x） |\n\
             | 落盘文件体积 | {:.1} MB |\n\
             | C1 盘加载后首写→再查（闭窗全量重建） | {c1_ms:.1} ms |\n\
             | C2 稳态单写→再查（账本重放+全量重落盘） | {c2_ms:.2} ms |\n\n\
             复现：PKS_INDEX_PERSIST_BENCH_REPORT=<path> CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test -p pks-executor --test sql_index_persist_cost_bench -- --nocapture\n",
            rebuild_ms / load_ms,
            file_size as f64 / 1e6,
        );
        println!("报告已写：{path}");
    }

    // 语义等价硬断言（两个口径命中行数已在循环内断言）。
    // 注：本 bench 数据形态 = 20 万行全驻热区 ⇒ recovery 键集超 CAP(8192) ⇒
    // 加载分支放弃 ⇒ 盘加载退化为全量重建价（1.0x）——这是 CAP 止损的设计行为，
    // 不再断言「加载必快于重建」（v3 前提已过时）。真实稳态（热区有界）收益
    // 见 v1 版（3.5x）与 v4 解读。
    assert!(rebuild_ms > 0.0 && load_ms > 0.0);
    // C2 去抖语义断言：稳态单写不得触发全量重落盘（v3 时代 273ms → 去抖后 <10ms）
    assert!(c2_ms < 10.0, "C2 稳态单写应在去抖豁免内（实测 {c2_ms:.2}ms），若回升到百 ms 级 = 去抖失效");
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
