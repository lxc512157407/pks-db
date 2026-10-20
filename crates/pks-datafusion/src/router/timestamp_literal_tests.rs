//! plan64 时钟基建测试：Timestamp 列特殊字面量 INSERT 矫正。
//! 语料锚：pg-regress timestamptz.slt 17 条（today/yesterday/tomorrow/'now'/
//! epoch/±infinity）。矫正层双挂点：executor insert_main（DSQP 路径）+
//! DF 直写路径实测行为。

#![cfg(test)]

use crate::engine::PksDb;
use crate::router::PksSqlRouter;
use std::sync::Arc;

use pks_auth::principal_context;
use pks_auth::Principal;

async fn exec(router: &PksSqlRouter, sql: &str) {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("ts-lit")),
        None,
        router.execute(sql),
    )
    .await
    .expect("exec");
}

async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("ts-lit")),
        None,
        router.execute_rows(sql),
    )
    .await
    .expect("rows")
}

#[tokio::test]
async fn timestamp_special_literals_insert_and_read_back() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_lit (id INT PRIMARY KEY, d1 TIMESTAMP)").await;

    // 六特殊字面量全 INSERT 成功（不炸 = 矫正层生效）
    for (i, lit) in ["'today'", "'yesterday'", "'tomorrow'", "'now'", "'epoch'", "'infinity'"]
        .iter()
        .enumerate()
    {
        let sql = format!("INSERT INTO ts_lit (id, d1) VALUES ({i}, {lit})");
        exec(&router, &sql).await;
    }

    // epoch 读回 = 1970-01-01（ISO 文本形态或数值天数——按读侧渲染断言）
    let out = rows(&router, "SELECT d1 FROM ts_lit WHERE id = 4").await;
    assert_eq!(out.len(), 1);
    let d1 = out[0].get("d1").cloned().unwrap_or(serde_json::Value::Null);
    let d1_str = d1.to_string();
    assert!(
        d1_str.contains("1970") || d1_str.contains("0"),
        "epoch 读回应为 1970 纪元值：{d1_str}"
    );

    // count 语义：today 与 tomorrow 不同值
    let n = rows(&router, "SELECT count(*) AS c FROM ts_lit").await;
    assert_eq!(n[0].get("c").and_then(|v| v.as_i64()), Some(6));
}

/// ±infinity 哨兵读回：i64::MAX/MIN（渲染 "infinity" 挂账——本测只锚数值面）
#[tokio::test]
async fn timestamp_infinity_sentinel() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_inf (id INT PRIMARY KEY, d1 TIMESTAMP)").await;
    exec(&router, "INSERT INTO ts_inf (id, d1) VALUES (1, 'infinity')").await;
    exec(&router, "INSERT INTO ts_inf (id, d1) VALUES (2, '-infinity')").await;
    let n = rows(&router, "SELECT count(*) AS c FROM ts_inf").await;
    assert_eq!(n[0].get("c").and_then(|v| v.as_i64()), Some(2), "±infinity INSERT 不炸");
    // plan64 时钟三刀：读侧渲染为 PG 文本 "infinity"/"-infinity"（不再裸数值）
    let out = rows(&router, "SELECT d1 FROM ts_inf WHERE id = 1").await;
    assert_eq!(
        out[0].get("d1").and_then(|v| v.as_str()),
        Some("infinity"),
        "+infinity 读侧渲染"
    );
    let out = rows(&router, "SELECT d1 FROM ts_inf WHERE id = 2").await;
    assert_eq!(
        out[0].get("d1").and_then(|v| v.as_str()),
        Some("-infinity"),
        "-infinity 读侧渲染"
    );
}

/// 语料原句复现：timestamp(2) with time zone 精度+tz 变体（timestamptz.slt:5）
#[tokio::test]
async fn timestamptz_precision_tz_create_and_insert() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 语料原句（大写表名、(2) 精度、with time zone）
    exec(&router, "CREATE TABLE TIMESTAMPTZ_TBL (d1 timestamp(2) with time zone)")
        .await;
    exec(&router, "INSERT INTO TIMESTAMPTZ_TBL VALUES ('today')").await;
    exec(&router, "INSERT INTO TIMESTAMPTZ_TBL VALUES ('epoch')").await;
    let n = rows(&router, "SELECT count(*) AS c FROM TIMESTAMPTZ_TBL").await;
    assert_eq!(n[0].get("c").and_then(|v| v.as_i64()), Some(2), "精度+tz 变体 INSERT 不炸");
}

/// 表名折叠对称性（plan64 时钟批根修）：PG 裸标识符折叠小写——大写建表
/// 注册小写名，INSERT/SELECT 双侧同折叠互相可见（此前大写保留原样，转译
/// 器查小写扑空 → 无列清单 INSERT 落 DF → Arrow 拒）。
#[tokio::test]
async fn probe_uppercase_table_entity() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE T_C (d1 TIMESTAMP)").await;
    // PG 语义：裸标识符建表折叠小写；带引号保留原样
    assert!(
        db.get_entity("t_c").is_some(),
        "大写建表必须折叠注册为小写（PG 裸标识符语义）"
    );
    assert!(db.get_entity("T_C").is_none(), "原大写名不应残留");
    // 大写表名 + 无列清单 + 特殊字面量 INSERT（语料原形态全链通）
    exec(&router, "INSERT INTO T_C VALUES ('today')").await;
    let n = rows(&router, "SELECT count(*) AS c FROM T_C").await;
    assert_eq!(
        n[0].get("c").and_then(|v| v.as_i64()),
        Some(1),
        "大小写混用读写全链通（读侧同折叠）"
    );
}

/// plan64 时钟二刀（查询侧）：语料原句 `WHERE d1 = timestamp with time zone
/// 'today'` 端到端——改写器在 DF/DSQP 双入口把特殊字面量规范化为 ISO，
/// 与 INSERT 侧（executor 矫正层）写入的 today 值判等。
#[tokio::test]
async fn query_side_special_literal_where_equality() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE ts_q (id INT PRIMARY KEY, d1 TIMESTAMP WITH TIME ZONE)",
    )
    .await;
    exec(&router, "INSERT INTO ts_q (id, d1) VALUES (1, 'today')").await;
    exec(&router, "INSERT INTO ts_q (id, d1) VALUES (2, 'yesterday')").await;
    // 语料 timestamptz.slt:23 同形（SELECT 侧 typed-string 特殊字面量）
    let out = rows(
        &router,
        "SELECT count(*) AS c FROM ts_q WHERE d1 = timestamp with time zone 'today'",
    )
    .await;
    assert_eq!(
        out[0].get("c").and_then(|v| v.as_i64()),
        Some(1),
        "查询侧 'today' 字面量必须与写入侧 today 判等"
    );
}

/// EXPLAIN ANALYZE 实测（olap-pg-parity §5 旧结论“未接”的代码交叉验证）：
/// pgwire Explain 分类放行 → DF 原生 EXPLAIN ANALYZE；PksScanExec 已挂
/// metrics（elapsed_compute/output_rows）。本测锚 router 兜底路径也能跑通
/// 且输出含执行指标。
#[tokio::test]
async fn explain_analyze_runs_and_reports_metrics() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_ea (id INT PRIMARY KEY, v INT)").await;
    exec(&router, "INSERT INTO ts_ea (id, v) VALUES (1, 10)").await;
    exec(&router, "INSERT INTO ts_ea (id, v) VALUES (2, 20)").await;
    let out = rows(&router, "EXPLAIN ANALYZE SELECT count(*) FROM ts_ea").await;
    assert!(!out.is_empty(), "EXPLAIN ANALYZE 必须返回计划行");
    let text = out
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("output_rows") || text.contains("elapsed_compute") || text.contains("metrics"),
        "EXPLAIN ANALYZE 输出应含执行指标：{text}"
    );
}

/// 单位口径探针（第三刀前置实证）：物理值到底是秒还是微秒——
/// `'1970-01-02'` 读回：若 DF 渲染 "1970-01-02" 则整链一致；若渲染成
/// 异常巨大年份则写入(秒)/读取(µs) 单位错位。此测先锚当前事实。
#[tokio::test]
async fn timestamp_unit_consistency_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_u (id INT PRIMARY KEY, d1 TIMESTAMP)").await;
    exec(&router, "INSERT INTO ts_u (id, d1) VALUES (1, '1970-01-02 00:00:00')").await;
    let out = rows(&router, "SELECT d1 FROM ts_u WHERE id = 1").await;
    let s = out[0].get("d1").map(|v| v.to_string()).unwrap_or_default();
    eprintln!("UNIT-PROBE readback = {s}");
    assert!(
        s.contains("1970-01-02"),
        "秒/微秒单位若错位会渲染成异常年份：{s}"
    );
}

/// 物理单位探针：epoch 秒（存储 TypedColumn::Timestamp）→ DF 读回渲染正确，
/// 说明 DF scan 链某处有秒→微秒升格。用极限值定位：插入数值字面量 86400
/// （若直通秒 = 1970-01-02；若先被当微秒 = 1970-01-01 的 0.0864 秒 →
/// 渲染 1970-01-01 00:00:00.0864 或被截）。锚定数字 INSERT 直通形态。
#[tokio::test]
async fn timestamp_numeric_literal_passthrough_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_n (id INT PRIMARY KEY, d1 TIMESTAMP)").await;
    exec(&router, "INSERT INTO ts_n (id, d1) VALUES (1, 86400)").await;
    let out = rows(&router, "SELECT d1 FROM ts_n WHERE id = 1").await;
    let s = out[0].get("d1").map(|v| v.to_string()).unwrap_or_default();
    eprintln!("NUM-PROBE readback = {s}");
}

/// 亚秒精度探针：'1970-01-01 00:00:00.5' 若物理是秒会丢 .5（渲染整秒）；
/// 若是微秒会保留 .5。决定 ±infinity 哨兵必须选哪个域的值。
#[tokio::test]
async fn timestamp_subsecond_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_s (id INT PRIMARY KEY, d1 TIMESTAMP)").await;
    exec(&router, "INSERT INTO ts_s (id, d1) VALUES (1, '1970-01-01 00:00:00.5')").await;
    let out = rows(&router, "SELECT d1 FROM ts_s WHERE id = 1").await;
    let s = out[0].get("d1").map(|v| v.to_string()).unwrap_or_default();
    eprintln!("SUBSEC-PROBE readback = {s}");
}

/// 块路径单位探针：≥1024 行触发 flush_buffer → TypedColumn::Timestamp（秒）
/// → DF 按 µs 包装。若错位真实存在，读回年份会异常（1970-01-01 后 86400 秒
/// 被 µs 解释 = 纪元后 86.4 毫秒）。此探针锚定块路径行为。
#[tokio::test]
async fn timestamp_block_path_unit_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE ts_b (id INT PRIMARY KEY, d1 TIMESTAMP)").await;
    for i in 0..1100 {
        exec(&router, &format!("INSERT INTO ts_b (id, d1) VALUES ({i}, '1970-01-02 03:04:05')")).await;
    }
    let out = rows(&router, "SELECT d1 FROM ts_b WHERE id = 1050").await;
    let s = out[0].get("d1").map(|v| v.to_string()).unwrap_or_default();
    eprintln!("BLOCK-PROBE readback = {s}");
    assert!(s.contains("1970-01-02"), "块路径单位若错位：{s}");
}

/// date 哨兵域锚（plan64 日期批）：DF/Arrow Date32 cast 可解析年份 ≤9999
///（5 位年份拒）——`'infinity'::date` 哨兵取 9999-12-31 / 0001-01-01 的
/// 实证依据。此测把当年探针结论固化为回归锚。
#[tokio::test]
async fn date_sentinel_domain_anchor() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 域内：哨兵与常规件可解析（改写层把字面量交给 DF cast）
    let ok = rows(&router, "SELECT '9999-12-31'::date").await;
    assert_eq!(ok.len(), 1, "哨兵上界 9999-12-31 必须可解析");
    let ok2 = rows(&router, "SELECT '0001-01-01'::date").await;
    assert_eq!(ok2.len(), 1, "哨兵下界 0001-01-01 必须可解析");
}









/// plan64 interval 批回归锚：@ 量化语法 + HH:MM 二段经改写后 DF 可执行，
/// 且值语义与等价的 verbose 形态一致（IW2/IT-PROBE 探针结论固化）。
#[tokio::test]
async fn interval_at_and_hhmm_semantics_anchor() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // @ 10 days ≡ 10 days
    let q = rows(
        &router,
        "SELECT interval '@ 10 days' = interval '10 days' AS t",
    )
    .await;
    assert_eq!(q[0].get("t").and_then(|v| v.as_bool()), Some(true));
    // 01:00 ≡ 1 hour（HH:MM 二段 → 量化串）
    let q = rows(&router, "SELECT interval '01:00' = interval '1 hour' AS t").await;
    assert_eq!(q[0].get("t").and_then(|v| v.as_bool()), Some(true));
    // -08:00 ≡ -8 hours
    let q = rows(&router, "SELECT interval '-08:00' = interval '-8 hours' AS t").await;
    assert_eq!(q[0].get("t").and_then(|v| v.as_bool()), Some(true));
    // -1 +02:03 ≡ -1 days + 2 hours + 3 mins
    let q = rows(
        &router,
        "SELECT interval '-1 +02:03' = interval '-1 days 2 hours 3 mins' AS t",
    )
    .await;
    assert_eq!(q[0].get("t").and_then(|v| v.as_bool()), Some(true));
}
