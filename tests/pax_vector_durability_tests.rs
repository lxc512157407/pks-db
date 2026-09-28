//! PAX（默认引擎）向量「随行耐久落盘」回归测试 —— 与 bitcask 版对等的契约护栏。
//!
//! 背景：`tests/vector_durability_crash_tests.rs` 显式锚定 bitcask（系统段落在其
//! 行值 envelope）。而 `PksDb::open_path` / `PksDbBuilder` 的**默认引擎是 PAX**
//! （列存），其列式块无「非 schema 字段」落点，`$vector` 走 `PaxTable` 的 per-key
//! sidecar（`system_values`）+ 冷层旁车 `<table>.pax.sys`。本文件即验证 PAX 路径
//! 与 bitcask 路径**契约等价**（docs/design/vector-durability.md §6.2/§6.3 #3/#7）。
//!
//! 断言：
//!   (a) 同进程（未重启）`with_vector=true` 即回带 `$vector` 且逐位相等；
//!   (b) 崩溃（删除 `.pksv` 检查点）重启后 top-N 与崩溃前一致（从耐久行重建 HNSW）；
//!   (c) 重启后 `with_vector` 回读逐位相等（WAL replay 还原 system_values）；
//!   (d) 位置契约零回归：普通字段 key/name 重启后仍正确，且 Select 不泄漏 `$vector`；
//!   (e) 优雅关闭（保留 `.pksv`）重开不叠加（幂等）。
//!
//! 运行：`cargo test -p pks-db --no-default-features --features vector-search --test pax_vector_durability_tests`
//!
//! 先红后绿：移除 PAX 系统列 sidecar（`insert_row` 抽取）或读路径挂载，则 (a) 立即
//! 转红；移除 WAL replay 还原，则 (b)/(c) 转红。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

/// 默认引擎开库（不指定 engine → PAX，与生产 `PksDb::open_path` 同口径）。
fn open_default(path: &std::path::Path) -> PksDb {
    PksDbBuilder::persistent(path)
        .build()
        .expect("open default (pax) failed")
}

fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("pv-rec")), None, || {
        database.execute(req)
    })
}

fn pv_entity() -> EntityDef {
    EntityDef {
        table_name: "pv".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "key".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 非共线可区分向量（同 bitcask 版），保证 query=vec_of(TARGET) 时 TARGET 为最近邻。
fn vec_of(i: i64, dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|d| {
            let id = i as f32;
            let dd = d as f32;
            id * (1.0 + dd) + dd * dd * 3.0
        })
        .collect()
}

fn create_table(db: &PksDb) {
    db.create_table(pv_entity()).expect("create_table failed");
}

fn insert_vectors(db: &PksDb, n: i64, dim: usize) {
    let batch: Vec<serde_json::Value> = (0..n)
        .map(|i| json!({"key": i, "$vector": vec_of(i, dim), "name": format!("v{}", i)}))
        .collect();
    let resp = exec_db(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "pv".into(),
            data: serde_json::Value::Array(batch),
            ..Default::default()
        },
    )
    .expect("insert failed");
    assert_eq!(resp.status, "success", "插入失败: {:?}", resp.error);
}

fn search(db: &PksDb, query: &[f32], top_k: usize) -> pks_db::protocol::DsqpResponse {
    let resp = exec_db(
        db,
        &DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "pv".into(),
            vector: Some(query.to_vec()),
            top_k: Some(top_k),
            vector_field: Some("$vector".to_string()),
            with_vector: true,
            ..Default::default()
        },
    )
    .expect("vector search failed");
    resp
}

fn ids(resp: &pks_db::protocol::DsqpResponse) -> Vec<i64> {
    let mut v: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|row| row.get("_id").and_then(|x| x.as_i64()))
        .collect();
    v.sort();
    v
}

/// 断言行 TARGET 的 `$vector` 回读与 `vec_of(TARGET)` 逐位相等。
fn assert_vector_exact(resp: &pks_db::protocol::DsqpResponse, target: i64, dim: usize) {
    let got = resp
        .data
        .iter()
        .find(|r| r.get("_id").and_then(|x| x.as_i64()) == Some(target))
        .and_then(|r| r.get("$vector").and_then(|x| x.as_array()))
        .unwrap_or_else(|| {
            panic!(
                "PAX with_vector=true 应回带 $vector（id={}）——缺失即 Sidecar/挂载未生效，行={:?}",
                target, resp.data
            )
        });
    let expected = vec_of(target, dim);
    assert_eq!(got.len(), expected.len(), "回读向量维度应一致");
    for (g, w) in got.iter().zip(expected.iter()) {
        assert_eq!(
            g.as_f64().expect("$vector 元素应为 f64"),
            *w as f64,
            "PAX 回读向量必须与插入值逐位相等（f32→f64 无损）"
        );
    }
}

/// (a) 同进程（不重启）`with_vector` 即回带 `$vector` 且逐位相等。
///
/// 这是 PAX 系统列 sidecar 的**最直接**证据：写入经 `PaxTable::insert_row` 抽取
/// 系统列 → 读经 `attach_system_values` 挂载；（此前该值为空，回读恒缺席。）
#[test]
fn pax_same_process_with_vector_readback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("pv_inproc.pksdb");
    let db = open_default(&db_path);
    create_table(&db);

    const DIM: usize = 4;
    const N: i64 = 6;
    insert_vectors(&db, N, DIM);

    let resp = search(&db, &vec_of(3, DIM), N as usize);
    assert_eq!(resp.status, "success", "搜索失败: {:?}", resp.error);
    assert_eq!(resp.data.len(), N as usize, "top-N 应召回全部 N 行");
    assert!(ids(&resp).contains(&3), "TARGET 应被召回");
    assert_vector_exact(&resp, 3, DIM);
}

/// (b)(c)(d) 崩溃（删 `.pksv`）→ 重启 → 检索一致 + 回读逐位 + 位置契约。
#[test]
fn pax_vector_rows_survive_crash_and_rebuild() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("pv_crash.pksdb");

    const DIM: usize = 4;
    const N: i64 = 12;
    const TARGET: i64 = 7;
    let query = vec_of(TARGET, DIM);

    let before_ids: Vec<i64>;
    {
        let db = open_default(&db_path);
        create_table(&db);
        insert_vectors(&db, N, DIM);
        let before = search(&db, &query, N as usize);
        assert_eq!(before.status, "success");
        before_ids = ids(&before);
        assert_eq!(before_ids, (0..N).collect::<Vec<i64>>());
        // 真实崩溃模拟：drop 的 flush 会落盘 `.pksv` 检查点，删除之，迫使重启
        // 只能从耐久行（PAX 经 WAL replay 还原 system_values）重建 HNSW。
        drop(db);
        let _ = std::fs::remove_dir_all(db_path.join("vectors"));
    }

    let db = open_default(&db_path);
    let after = search(&db, &query, N as usize);
    assert_eq!(after.status, "success", "恢复后搜索失败: {:?}", after.error);
    assert_eq!(
        after.data.len(),
        N as usize,
        "恢复后 top-N 应召回全部 N 向量（HNSW 从耐久行完整重建）"
    );
    assert_eq!(
        ids(&after),
        before_ids,
        "恢复后 top-N 集合应与崩溃前一致（#15 重建确定性）"
    );
    // (c) 回读逐位
    assert_vector_exact(&after, TARGET, DIM);

    // (d) 位置契约零回归 + 不泄漏系统列
    let sel = exec_db(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "pv".into(),
            ..Default::default()
        },
    )
    .expect("select after reopen failed");
    assert_eq!(sel.status, "success");
    let row = sel
        .data
        .iter()
        .find(|r| r.get("name").and_then(|x| x.as_str()) == Some(format!("v{}", TARGET).as_str()))
        .expect("位置字段 name 应可经 Select 取回（位置契约零回归）");
    assert_eq!(row.get("key").and_then(|x| x.as_i64()), Some(TARGET));
    assert!(
        !row.contains_key("$vector"),
        "Select 不应泄漏 $vector 系统列（系统列独立通道）"
    );
}

/// (e) 优雅关闭（保留 `.pksv`）重开幂等：检查点与行重建不得叠加成重复条目。
#[test]
fn pax_graceful_reopen_keeps_index_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("pv_graceful.pksdb");

    const DIM: usize = 4;
    const N: i64 = 8;
    let query = vec_of(3, DIM);

    let before_ids: Vec<i64>;
    {
        let db = open_default(&db_path);
        create_table(&db);
        insert_vectors(&db, N, DIM);
        let before = search(&db, &query, N as usize);
        before_ids = ids(&before);
        assert_eq!(before_ids, (0..N).collect::<Vec<i64>>());
        drop(db); // 保留 .pksv 检查点
    }

    let db = open_default(&db_path);
    let after = search(&db, &query, N as usize);
    assert_eq!(after.status, "success");
    assert_eq!(after.data.len(), N as usize, "优雅重开 top-N 应恰好 N 个结果");
    assert_eq!(
        ids(&after),
        before_ids,
        "优雅重开后 top-N 集合应一致（检查点与行重建不得叠加成重复条目）"
    );
    assert_vector_exact(&after, 3, DIM);
}

/// (f) 非向量行与向量行共存：非向量行存活、不泄漏系统列；向量行仍可回读。
#[test]
fn pax_non_vector_and_vector_rows_coexist() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("pv_mixed.pksdb");
    {
        let db = open_default(&db_path);
        create_table(&db);
        let plain = exec_db(
            &db,
            &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "pv".into(),
                data: json!({"key": 1, "name": "plain"}),
                ..Default::default()
            },
        )
        .expect("insert plain");
        assert_eq!(plain.status, "success");
        let v = exec_db(
            &db,
            &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "pv".into(),
                data: json!({"key": 2, "$vector": vec_of(2, 4), "name": "hasvec"}),
                ..Default::default()
            },
        )
        .expect("insert vector");
        assert_eq!(v.status, "success");
        drop(db);
        let _ = std::fs::remove_dir_all(db_path.join("vectors"));
    }

    let db = open_default(&db_path);
    let plain = exec_db(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "pv".into(),
            ..Default::default()
        },
    )
    .expect("select");
    let row = plain
        .data
        .iter()
        .find(|r| r.get("name").and_then(|x| x.as_str()) == Some("plain"))
        .expect("非向量行应存活");
    assert!(
        !row.contains_key("$vector"),
        "非向量行不应泄漏 $vector（字节兼容、零回归）"
    );

    let vsearch = search(&db, &vec_of(2, 4), 3);
    assert!(
        ids(&vsearch).contains(&2),
        "向量行恢复后应可被召回并回读"
    );
    assert_vector_exact(&vsearch, 2, 4);
}
