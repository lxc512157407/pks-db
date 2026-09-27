//! ctas_ndjson_null_tests（自 router.rs 内联块外置，内容 1:1）。

#![cfg(test)]
//! 真_bug #8 探针（2026-09-15 起为历史语境——CTAS 灌入已改 data_arrow
//! 直灌，不再走 NDJSON 中转；本组仅锁 arrow-json writer 库对 null List
//! 槽位的编码行为，供未来 JSON 路径回归时参照）。
//! DuckDB 语料形态：`SELECT [i] l FROM range(1000) UNION ALL SELECT NULL`
//! —— l 列 List(Int64)，末 3 行是裸 NULL（整个 list 为 null）。
//! arrow-json writer 输出字段缺失 `{}`（非 `"l":null`）；data_arrow 路径
//! 的裸 NULL 槽位由 decode 侧 is_null → 显式 null（语义一致，形态不同）。

#[test]
fn arrow_json_null_list_slot_encoding() {
    use datafusion::arrow::array::ArrayRef;
    use std::sync::Arc;

    // 构造 ListArray：[[0], [1], null, [3]]（第 3 槽位整体为 null）。
    // 走 ListBuilder：append_value([x]) = 非 null 槽位，append_null() =
    // 整个 list 为 null（validity bitmap=0），语义与 DuckDB
    // `SELECT [i] UNION ALL SELECT NULL` 的裸 NULL 一致。
    use datafusion::arrow::array::ListBuilder;
    let values_builder = datafusion::arrow::array::Int64Builder::new();
    let mut lb = ListBuilder::new(values_builder);
    lb.values().append_value(0);
    lb.append(true); // [0]
    lb.values().append_value(1);
    lb.append(true); // [1]
    lb.append(false); // null（整个 list 为 null）
    lb.values().append_value(3);
    lb.append(true); // [3]
    let list = lb.finish();
    let col: ArrayRef = Arc::new(list);
    let batch = datafusion::arrow::record_batch::RecordBatch::try_from_iter(vec![(
        "l",
        col,
    )])
    .unwrap();

    // 与 router CTAS 同款 writer
    use datafusion::arrow::json::writer::WriterBuilder as JsonWriterBuilder;
    let mut buf = Vec::new();
    let mut writer = JsonWriterBuilder::new()
        .build::<_, datafusion::arrow::json::writer::LineDelimited>(&mut buf);
    writer.write_batches(&[&batch]).unwrap();
    let ndjson = String::from_utf8(buf).unwrap();
    eprintln!("[CTAS探针] NDJSON 输出:\n{ndjson}");

    // 探针记录的真实现状（2026-09-13）：arrow-json writer 对 null List 槽位
    // 输出 {} —— 字段直接缺失（既不是 null 也不是 [null]）。这使 CTAS 的
    // BulkInsert 行缺失 l 字段，存储层兜底决定落库形态（[null] 包层的
    // 来源在缺字段兜底，不在 NDJSON 编码本身）。
    let lines: Vec<&str> = ndjson.lines().collect();
    assert_eq!(lines.len(), 4, "应有 4 行");
    assert_eq!(lines[0], "{\"l\":[0]}");
    assert_eq!(lines[1], "{\"l\":[1]}");
    assert_eq!(lines[2], "{}", "null List 槽位输出空对象（字段缺失）——真_bug #8 根因");
    assert_eq!(lines[3], "{\"l\":[3]}");
}

/// 2026-09-26 回归锚（MTR 语料三分法 SET 挂账收编，两台账 30 处）：
/// MySQL 系 SET 会话语句此前直落 DataFusion 报 "SetTransaction not
/// implemented" / "could not find config namespace"——现按 no-op 接受。
/// 不在白名单的未知变量保持原 DF 报错路径（不吞未知面）。
/// （本模块 use 面窄，依赖局部引入）
#[tokio::test]
async fn set_session_statements_noop_accepted() {
    use crate::PksSqlRouter;
    use crate::auth::{Principal, scope_principal};
    use crate::engine::PksDb;
    use std::sync::Arc;
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    for sql in [
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
        "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        "SET TRANSACTION READ ONLY",
        "SET transaction_read_only = 0",
        "SET SESSION autocommit = 1",
        "SET sql_mode = 'STRICT_TRANS_TABLES'",
    ] {
        scope_principal(Some(Principal::super_admin("set-repro")), async {
            let r = router.execute(sql).await;
            assert!(r.is_ok(), "SET no-op 面应接受: {sql} -> {:?}", r.err());
        })
        .await;
    }

    // 未知变量：保持既有 DataFusion 报错（收编面不越权）
    scope_principal(Some(Principal::super_admin("set-repro")), async {
        let r = router.execute("SET definitely_not_a_real_var = 1").await;
        assert!(r.is_err(), "未知变量不吞——保持 DF 原报错路径");
    })
    .await;
}
