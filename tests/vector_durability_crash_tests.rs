//! 向量随行耐久落盘 —— 崩溃一致性回归测试（#15 + #16 的契约护栏）
//!
//! 方案 A 终态：向量 `$vector` 随行写入 `Row.system_values` 系统段（端锚定
//! `0xFE`），与位置数组（`field_names`/`values`）零耦合；崩溃恢复时从耐久行
//! 重建 HNSW（`rebuild_vector_indexes_on_recover`，#15），搜索结果逐位回读原向量
//! （`with_vector` 回读，#16）。
//!
//! 本文件在不调用 `flush()` 的情况下 drop executor 模拟"崩溃"（bitcask 为
//! 日志结构存储，insert 即 append 落盘，同进程内 drop 不丢数据），随后
//! `open_path` 重新打开触发 `recover_from_disk` → 重建向量索引，断言：
//!
//!   (a) 恢复后向量检索 top-1 / top-k 与崩溃前一致（不丢、不陈旧）；
//!   (b) `with_vector=true` 回读的 `$vector` 与插入值逐位相等（f32→f64 无损）；
//!   (c) 位置契约零回归：普通字段（key/name）在恢复后 Select 依然正确；
//!   (d) 非向量行字节兼容：不含 `$vector` 的行恢复后存活且无系统段泄漏。
//!
//! 运行：`cargo test --test vector_durability_crash_tests --features vector-search`
//!
//! 先红后绿：若移除系统段编码（#16）或恢复重建（#15），以下断言将转红——
//!   - 移除 #16 编码 ⇒ `system_values` 不落盘 ⇒ with_vector 回读为空 ⇒ (b) 失败；
//!   - 移除 #15 重建 ⇒ 重开后 HNSW 为空 ⇒ 向量检索返回空/错 ⇒ (a) 失败。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

/// 显式以 **bitcask** 引擎开库（而非 `PksDb::open_path` 的默认 PAX）。
///
/// 本套用例验证的是「`$vector` 随行耐久落盘于 `Row.system_values` 系统段」这一
/// 契约：其耐久编码落在 bitcask 的行值 envelope（`row_codec` 的 system section）。
/// PAX（默认列存引擎）为对等实现，但载体不同——`PaxTable` 的 per-key sidecar
/// （`system_values`）+ 冷层旁车 `<table>.pax.sys`；两路径契约等价，PAX 侧由
/// `tests/pax_vector_durability_tests.rs` 独立守护（见 `docs/design/vector-durability.md`
/// §6.2/§6.3 实现清单 #3/#7）。本回归显式锚定 bitcask，与其文件头「bitcask 为
/// 日志结构存储」的前提一致（insert 即 append 落盘，同进程 drop 不丢数据）。
fn open_bitcask(path: &std::path::Path) -> PksDb {
    PksDbBuilder::persistent(path)
        .with_engine("bitcask")
        .build()
        .expect("open bitcask failed")
}

/// 与 crash_recovery_tests.rs 同款超管接线（本文件聚焦耐久而非认证）。
fn exec_db(database: &PksDb, req: &DsqpRequest) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(
        Some(Principal::super_admin("vd-crash-rec")),
        None,
        || database.execute(req),
    )
}

fn vd_entity() -> EntityDef {
    EntityDef {
        table_name: "vd".into(),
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

/// 生成 dim 维可区分、非共线向量：row i 的各分量随 d 以不同速率变化，
/// 保证不同 i 的方向互不相同（避免向量共线时相似度全部相等、无法区分）。
/// query = vec_of(TARGET) 即第 TARGET 行的精确向量，检索时距离 0 / 余弦 1.0，必为最近邻。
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
    // 表结构通过 EntityDef 直接建（与 crash_recovery_tests.rs 同款接线）。
    // DsqpOperation 无 CreateTable 变体，建表走 db.create_table()。
    db.create_table(vd_entity()).expect("create_table failed");
}

/// 插入 n 行向量（key=i, $vector=vec_of(i), name="v{i}"）。
fn insert_vectors(db: &PksDb, n: i64, dim: usize) {
    let batch: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            json!({
                "key": i,
                "$vector": vec_of(i, dim),
                "name": format!("v{}", i),
            })
        })
        .collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "vd".into(),
        data: serde_json::Value::Array(batch),
        ..Default::default()
    };
    let resp = exec_db(db, &req).expect("insert failed");
    assert_eq!(resp.status, "success", "插入失败: {:?}", resp.error);
}

fn search(
    db: &PksDb,
    query: &[f32],
    top_k: usize,
    with_vector: bool,
) -> pks_db::protocol::DsqpResponse {
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "vd".into(),
        vector: Some(query.to_vec()),
        top_k: Some(top_k),
        vector_field: Some("$vector".to_string()),
        with_vector,
        ..Default::default()
    };
    exec_db(db, &req).expect("vector search failed")
}

/// 取搜索结果中的 `_id` 升序集合
fn ids(resp: &pks_db::protocol::DsqpResponse) -> Vec<i64> {
    let mut v: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|row| row.get("_id").and_then(|x| x.as_i64()))
        .collect();
    v.sort();
    v
}

#[test]
fn vector_rows_survive_crash_and_rebuild() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let db_path = dir.path().join("vd_crash.pksdb");

    const DIM: usize = 4;
    const N: i64 = 12;
    const TARGET: i64 = 7; // 查询向量 = 第 7 行的向量
    let query = vec_of(TARGET, DIM);

    // ── 写入阶段（不 flush，drop 即模拟崩溃）──
    // 崩溃前基准：top-N（取全部）检索，记录完整 id 集合
    let before_ids: Vec<i64>;
    {
        let db = open_bitcask(&db_path);
        create_table(&db);
        insert_vectors(&db, N, DIM);

        let before = search(&db, &query, N as usize, true);
        assert_eq!(before.status, "success");
        assert_eq!(
            before.data.len(),
            N as usize,
            "崩溃前 top-N 应召回全部 N 个向量"
        );
        before_ids = ids(&before);
        assert_eq!(
            before_ids,
            (0..N).collect::<Vec<i64>>(),
            "崩溃前 top-N 应覆盖全部 key"
        );

        // 真实崩溃模拟：`PksDb::Drop` 会调用 `flush()` → 落盘 `<dir>/vectors/*.pksv`
        // 向量检查点（`db_drop.rs` B56 / `vector_persist.rs`）。若保留检查点，则重启后
        // 向量可由 `.pksv` 恢复，掩盖"随行耐久"通道是否真正成立。故显式删除检查点目录，
        // 制造契约所述的崩溃状态——"行已提交、向量未 flush"——迫使重启只能从耐久行的
        // `system_values` 重建 HNSW（#15）并回读（#16）。
        drop(db);
        let _ = std::fs::remove_dir_all(db_path.join("vectors"));
    }

    // ── 重新打开（触发 recover_from_disk → rebuild_vector_indexes_on_recover #15）──
    let db = open_bitcask(&db_path);

    // (a) 恢复后 top-N 召回全部 N 个向量，且与崩溃前一致
    //     （top-N 取全部 → 与度量/ANN 近似无关，可确定性验证 #15 重建完整性）
    let after = search(&db, &query, N as usize, true);
    assert_eq!(after.status, "success", "恢复后搜索失败: {:?}", after.error);
    assert_eq!(
        after.data.len(),
        N as usize,
        "恢复后 top-N 应召回全部 N 个向量（HNSW 应从耐久行完整重建）"
    );
    let after_ids = ids(&after);
    assert_eq!(
        after_ids, before_ids,
        "恢复后 top-N 集合应与崩溃前一致（不丢、不陈旧，#15 重建确定性）"
    );

    // (b) with_vector 回读逐位相等（#16）：精确匹配行 TARGET 的 $vector 与插入值一致
    //     TARGET 必在 top-N 结果中（全部召回），据此验证 $vector 系统列持久+回读无损。
    let after_vec = after
        .data
        .iter()
        .find(|r| r.get("_id").and_then(|x| x.as_i64()) == Some(TARGET))
        .and_then(|r| r.get("$vector").and_then(|x| x.as_array()))
        .expect("with_vector=true 应回带 $vector（TARGET 必在 top-N 中）");
    let expected = vec_of(TARGET, DIM);
    assert_eq!(after_vec.len(), expected.len(), "回读向量维度应一致");
    for (got, want) in after_vec.iter().zip(expected.iter()) {
        let got_f = got.as_f64().expect("回读 $vector 元素应为 f64");
        assert_eq!(
            got_f, *want as f64,
            "回读向量必须与原插入值逐位相等（f32→f64 无损）"
        );
    }

    // (c) 位置契约零回归：普通字段 name/key 在恢复后 Select 仍正确（无过滤全表扫描）
    let sel = exec_db(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "vd".into(),
            ..Default::default()
        },
    )
    .expect("select after reopen failed");
    assert_eq!(sel.status, "success");
    let row = sel
        .data
        .iter()
        .find(|r| {
            r.get("name").and_then(|x| x.as_str()) == Some(format!("v{}", TARGET).as_str())
        })
        .expect("应能通过 Select 取回恢复后的行（位置契约）");
    assert_eq!(
        row.get("name").and_then(|x| x.as_str()),
        Some(format!("v{}", TARGET).as_str()),
        "位置字段 name 恢复后应保持正确（位置契约零回归）"
    );
    // 位置字段 key 在恢复后保持正确（若存在）
    if let Some(k) = row.get("key").and_then(|x| x.as_i64()) {
        assert_eq!(k, TARGET, "位置字段 key 恢复后应保持正确（位置契约零回归）");
    }
}

#[test]
fn non_vector_rows_survive_reopen_without_system_section() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let db_path = dir.path().join("vd_nonvec.pksdb");

    {
        let db = open_bitcask(&db_path);
        create_table(&db);
        // 纯位置行（不含 $vector）
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "vd".into(),
            data: json!({"key": 1, "name": "plain"}),
            ..Default::default()
        };
        let resp = exec_db(&db, &req).expect("insert plain row failed");
        assert_eq!(resp.status, "success");
        // 同表再插一条带向量的，验证两路互不污染
        let vreq = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "vd".into(),
            data: json!({"key": 2, "$vector": vec_of(2, 4), "name": "hasvec"}),
            ..Default::default()
        };
        let vresp = exec_db(&db, &vreq).expect("insert vector row failed");
        assert_eq!(vresp.status, "success");
        // 同 test 1：删除 `.pksv` 检查点，制造真实崩溃态（向量仅随行耐久可恢复）。
        drop(db);
        let _ = std::fs::remove_dir_all(db_path.join("vectors"));
    }

    let db = open_bitcask(&db_path);

    // 非向量行恢复后存活，且 Select 仅返回位置字段（不泄漏 $vector 系统列）。
    // 用无过滤全表扫描 + name 定位，规避主键等值过滤的特殊路由。
    let plain = exec_db(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "vd".into(),
            ..Default::default()
        },
    )
    .expect("select plain failed");
    assert_eq!(plain.status, "success");
    let row = plain
        .data
        .iter()
        .find(|r| r.get("name").and_then(|x| x.as_str()) == Some("plain"))
        .expect("纯位置行应存活（reopen 后 select-all）");
    assert_eq!(
        row.get("name").and_then(|x| x.as_str()),
        Some("plain"),
        "非向量行 name 应正确"
    );
    assert!(
        !row.contains_key("$vector"),
        "非向量行不应泄漏 $vector 系统列（字节兼容、零回归）"
    );

    // 带向量行恢复后仍可被向量检索召回
    let q = vec_of(2, 4);
    let vsearch = search(&db, &q, 3, false);
    assert_eq!(vsearch.status, "success");
    let has_key2 = vsearch
        .data
        .iter()
        .any(|r| r.get("_id").and_then(|x| x.as_i64()) == Some(2));
    assert!(has_key2, "带向量行恢复后应可被向量检索召回");
}

/// 幂等回归（#15 附带修复）：**优雅关闭**（drop → flush 落盘 `.pksv` 检查点）后
/// 重开，`load_vector_stores`（读检查点）与 `rebuild_vector_indexes_on_recover`
/// （从耐久行重建）**不得叠加**——否则同一 key 被索引两份，top-k 返回重复 id、
/// 召回虚高、删除的向量幽灵复活。
///
/// 本用例**保留** `.pksv`（与 test 1 删除检查点相反），专测两条恢复路径的交汇：
/// 行是唯一真相源，重建必须**覆盖**检查点而非**追加**。
#[test]
fn graceful_reopen_keeps_vector_index_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let db_path = dir.path().join("vd_graceful.pksdb");

    const DIM: usize = 4;
    const N: i64 = 8;
    let query = vec_of(3, DIM);

    let before_ids: Vec<i64>;
    {
        let db = open_bitcask(&db_path);
        create_table(&db);
        insert_vectors(&db, N, DIM);
        let before = search(&db, &query, N as usize, true);
        assert_eq!(before.status, "success");
        before_ids = ids(&before);
        assert_eq!(before_ids, (0..N).collect::<Vec<i64>>());
        // 优雅关闭：drop 触发 flush，落盘 `.pksv` 检查点（**保留**）
        drop(db);
    }

    // 重开：检查点 + 行重建交汇，索引必须仍恰好为 N 个（不叠加成 2N）
    let db = open_bitcask(&db_path);
    let after = search(&db, &query, N as usize, true);
    assert_eq!(after.status, "success", "优雅重开搜索失败: {:?}", after.error);
    assert_eq!(
        after.data.len(),
        N as usize,
        "优雅重开 top-N 应恰好 N 个结果"
    );
    let after_ids = ids(&after);
    // 若检查点与重建叠加（同 key 索引两份），top-N 会命中重复的高分 key
    // （如 [4,4,5,5,6,6,7,7]），集合不等于 {0..N}——此断言即捕获该回归。
    assert_eq!(
        after_ids, before_ids,
        "优雅重开后 top-N 集合应与关闭前一致（检查点与行重建不得叠加成重复条目）"
    );
}
