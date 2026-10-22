//! 探针（2026-10-20，矩阵 v4 前置实证）：横评"推断格"转实证。
//!
//! 背景：`traditional-feature-matrix.md` 横评中 FULL OUTER JOIN 记 1 分
//! 系"DF 55 内核能力 + join.slt 期望为真实结果集（含 null 填充行）"的推断，
//! 无单测直证；generate_series 整数形态有接线实证但 timestamp/interval/
//! numeric 变体无任何通过记录。本文件直连 router 实测，两个问题一次钉死：
//! 1. FULL OUTER JOIN（join.slt:1783 J1_TBL/J2_TBL 原形态，USING 合并语义，
//!    期望 15 行 = 7 匹配 + 4 左单侧(i=4/6/7/8) + 4 个 NULL-i 行不匹配）；
//! 2. generate_series 变体边界：timestamp+interval（timestamp.slt:1330 原形态
//!    28 行）/ int8 越界带符号串（int8.slt:702）/ step=0（PG 应报错）/
//!    infinity 流（timestamp.slt:1364 原形态 limit 10）。
//! 断言策略：FULL JOIN 用行数 + NULL 填充行做硬断言；变体项**能力差距允许
//! Err**（证据采集口径），但**不许挂死**（20s 超时，同 nullcast 回归）。

use std::sync::Arc;
use std::time::Duration;

use pks_auth::{Principal, scope_with_auth};
use pks_datafusion::PksSqlRouter;
use pks_engine::PksDb;

async fn run(r: &PksSqlRouter, sql: &str) -> Result<String, String> {
    scope_with_auth(Some(Principal::super_admin("probe")), None, async {
        r.execute(sql)
            .await
            .map(|resp| format!("{resp:?}"))
            .map_err(|e| e.to_string())
    })
    .await
}

/// 变体探针：Ok/Err 都算有效证据（返回状态串），超时 panic（挂死不可接受）。
async fn probe(r: &PksSqlRouter, sql: &str) -> (String, String) {
    match tokio::time::timeout(Duration::from_secs(20), run(r, sql)).await {
        Ok(Ok(text)) => ("ok".into(), text),
        Ok(Err(e)) => ("err".into(), e),
        Err(_) => panic!("HANG: {sql} 超过 20s 未返回"),
    }
}

/// 行集断言口径：execute_rows 出 JSON 对象行，按键名排序后序列化为规范串，
/// 集合比较免疫列序漂移（DSQP 出口 HashMap 键序随机的老坑，见 apis.rs 注释）。
async fn rows(r: &PksSqlRouter, sql: &str) -> Vec<String> {
    scope_with_auth(Some(Principal::super_admin("probe")), None, async {
        r.execute_rows(sql).await
    })
    .await
    .unwrap_or_else(|e| panic!("查询失败 [{sql}]: {e}"))
    .into_iter()
    .map(|v| {
        let obj = v.as_object().expect("行应为 JSON 对象");
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        keys.iter()
            .map(|k| format!("{k}={}", obj[*k]))
            .collect::<Vec<_>>()
            .join(",")
    })
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_outer_join_e2e_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // join.slt:1-75 原样夹具（J1 11 行 + J2 9 行）
    for sql in [
        "CREATE TABLE j1_tbl (i integer, j integer, t text)",
        "CREATE TABLE j2_tbl (i integer, k integer)",
        "INSERT INTO j1_tbl VALUES (1,4,'one'),(2,3,'two'),(3,2,'three'),(4,1,'four'),(5,0,'five'),(6,6,'six'),(7,7,'seven'),(8,8,'eight'),(0,NULL,'zero'),(NULL,NULL,'null'),(NULL,0,'zero')",
        "INSERT INTO j2_tbl VALUES (1,-1),(2,2),(3,-3),(2,4),(5,-5),(5,-5),(0,NULL),(NULL,NULL),(NULL,0)",
    ] {
        run(&router, sql).await.unwrap_or_else(|e| panic!("setup 失败 [{sql}]: {e}"));
    }

    let mut got = rows(
        &router,
        "SELECT * FROM j1_tbl FULL OUTER JOIN j2_tbl USING (i)",
    )
    .await;
    got.sort();
    assert_eq!(got.len(), 15, "FULL OUTER JOIN 应 15 行（7 匹配+4 左单侧+4 NULL-i），实测:\n{}", got.join("\n"));

    // NULL 填充证据①：4 行 i=NULL（两侧 NULL 互不匹配，各自保留 + 对侧补 NULL）
    let null_i = got.iter().filter(|r| r.contains("i=null")).count();
    assert_eq!(null_i, 4, "i=NULL 行应 4 行（J1 侧 2 + J2 侧 2），实测:\n{}", got.join("\n"));

    // NULL 填充证据②：左单侧行 k 为 null（i=4/6/7/8）
    let left_only = got
        .iter()
        .filter(|r| r.contains("four") || r.contains("six") || r.contains("seven") || r.contains("eight"))
        .filter(|r| r.contains("k=null"))
        .count();
    assert_eq!(left_only, 4, "左单侧 4 行应 k=null，实测:\n{}", got.join("\n"));

    // 合并语义证据：i=2 双匹配出两行（k=2 与 k=4）
    let two_matches = got.iter().filter(|r| r.contains("two")).count();
    assert_eq!(two_matches, 2, "i=2 应双匹配两行，实测:\n{}", got.join("\n"));

    // 右单侧证据：J2 (NULL,0) 行应 t=null 且 k=0
    assert!(
        got.iter().any(|r| r.contains("k=0") && r.contains("t=null")),
        "右单侧行 (i=NULL,k=0,t=null) 缺席，实测:\n{}",
        got.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generate_series_variants_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // —— timestamp + interval（timestamp.slt:1330 原形态；PG 期望 28 行含端点）——
    let (st, out) = probe(
        &router,
        "select * from generate_series('2020-01-01 00:00'::timestamp, '2020-01-02 03:00'::timestamp, '1 hour'::interval)",
    )
    .await;

    // —— int8 越界带符号串（int8.slt:702 原形态；PG 期望 11 行）——
    let (st2, out2) = probe(
        &router,
        "SELECT * FROM generate_series('+4567890123456789'::int8, '+4567890123456799'::int8)",
    )
    .await;

    // —— step=0（int8.slt:717；PG 语义应报错 step size cannot equal zero）——
    let (st0, out0) = probe(
        &router,
        "SELECT * FROM generate_series('+4567890123456789'::int8, '+4567890123456799'::int8, 0)",
    )
    .await;

    // —— infinity 流（timestamp.slt:1364 原形态；limit 截断防无限）——
    let (sti, outi) = probe(
        &router,
        "select generate_series('2022-01-01 00:00'::timestamp, 'infinity'::timestamp, '1 month'::interval) limit 10",
    )
    .await;

    // —— 已验项硬断言（2026-10-21 固化，边界见矩阵 v4 §二）——
    // int8 带符号越界串：11 行与 int8.slt:702 期望一致
    assert_eq!(st2, "ok", "int8 变体应通过: {out2}");
    assert!(out2.contains("4567890123456789") && out2.contains("4567890123456799"), "int8 端点值缺席: {out2}");
    assert!(out2.contains("row_count: 11"), "int8 应 11 行: {out2}");
    // step=0：PG 一致报错（int8.slt:717 本就期望 statement error）
    assert_eq!(st0, "err", "step=0 必须报错（防无限流）: {out0}");
    assert!(out0.to_lowercase().contains("zero"), "step=0 错误应提 zero: {out0}");
    // 空格分隔时间戳字面量：当前在字面量层失败（非 UDTF 缺席）——钉住边界，
    // plan64 时间字面量线落地后此断言需翻转（见消歧测试 T 分隔符形态全通）。
    assert_eq!(st, "err", "空格分隔字面量现状=失败，若翻转为 ok 说明 plan64 已落地: {out}");
    assert!(out.contains("parsing timestamp"), "空格形态应败于字面量解析层: {out}");
    // infinity 字面量：同属字面量层。注意本语句两个参数均未解（空格形态起点 +
    // infinity 终点），报错停在第一个参数——infinity 单独的失败证据在消歧测试
    // （T 形态起点 + infinity 终点 → "must contain at least 10 characters"）。
    assert_eq!(sti, "err", "infinity 字面量现状=失败: {outi}");
    assert!(outi.contains("parsing timestamp"), "应败于字面量解析层: {outi}");

    eprintln!(
        "PROBE ts_interval={st} int8_signed={st2} zero_step={st0} infinity_limit={sti}\n\
         ts_out={out}\nint8_out={out2}\nzero_out={out0}\ninf_out={outi}"
    );
}

/// 消歧（2026-10-20 二轮）：首轮 timestamp 变体败于字面量解析
/// （"Error parsing timestamp from '2020-01-01 00:00'"，空格分隔 cast 失败），
/// 非 UDTF 变体缺席。本测试把两层拆开：
/// 1. T 分隔符（RFC3339）时间戳串 → 若通，UDTF timestamp 变体实存，
///    阻塞点 = 空格分隔字面量（plan64 时间字面量线属地）；
/// 2. `'1 hour'::interval` 单独 cast → interval 字面量解析是否独立可行。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generate_series_ts_variant_disambiguation() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // interval 字面量单独 cast
    let (iv_st, iv_out) = probe(&router, "select '1 hour'::interval").await;

    // T 分隔符时间戳单独 cast
    let (ts_st, ts_out) = probe(&router, "select '2020-01-01T00:00:00'::timestamp").await;

    // T 分隔符全形式 generate_series（28 行期望同首轮）
    let (full_st, full_out) = probe(
        &router,
        "select * from generate_series('2020-01-01T00:00:00'::timestamp, '2020-01-02T03:00:00'::timestamp, '1 hour'::interval)",
    )
    .await;

    // infinity 字面量（timestamp.slt:1364 的另一半阻塞点）
    let (inf_st, inf_out) = probe(
        &router,
        "select generate_series('2022-01-01T00:00:00'::timestamp, 'infinity'::timestamp, '1 month'::interval) limit 3",
    )
    .await;

    // timestamptz 形态（timestamptz.slt 语料形态，时区依赖）
    let (tz_st, tz_out) = probe(
        &router,
        "select count(*) from generate_series('2021-12-31T23:00:00+00'::timestamptz, '2022-01-01T05:00:00+00'::timestamptz, '1 hour'::interval)",
    )
    .await;

    // —— 已验项硬断言（2026-10-21 固化）——
    // interval / T 分隔符时间戳 cast 均可独立解析
    assert_eq!((iv_st.as_str(), ts_st.as_str()), ("ok", "ok"), "字面量 cast 应通过: {iv_out} | {ts_out}");
    // T 分隔符全形式：UDTF timestamp 变体实存，28 行含端点（timestamp.slt:1330 期望）
    assert_eq!(full_st, "ok", "T 分隔符 generate_series 应通过（UDTF 变体实存）: {full_out}");
    assert!(full_out.contains("row_count: 28"), "T 分隔符应 28 行: {full_out}");
    // timestamptz 形态同样实存
    assert_eq!(tz_st, "ok", "timestamptz 变体应通过: {tz_out}");
    // infinity 字面量（BATCH-115 复核翻转，2026-10-21）：plan65 S11b ±infinity
    // 哨兵归一落地（pks-common resolve_pg_timestamptz_literal → Nanosecond 域
    // 内侧端点 2262-04-11），起点/终点均可解析——不再 err。
    // 形态契约：UDTF 返回 **单行 List**（row_count: 1），列表内按哨兵端点生成
    // 2863 个元素后收束（物化上限内，无挂死）。SQL 层 LIMIT 3 只作用在行数
    // （1 行 ≤ 3，无效果）——列表内截断属表函数物化上限的属地（挂账）。
    assert_eq!(inf_st, "ok", "infinity 终点应可解析（哨兵归一后）: {inf_out}");
    assert!(inf_out.contains("row_count: 1"), "UDTF 应单行 List 形态: {inf_out}");
    assert!(
        inf_out.contains("2863 elements"),
        "列表内应按哨兵端点生成 2863 元素收束: {inf_out}"
    );

    eprintln!(
        "PROBE2 interval_cast={iv_st} ts_cast={ts_st} ts_full={full_st}\n\
         iv_out={iv_out}\nts_out={ts_out}\nfull_out={full_out}\n\
         PROBE3 infinity_T={inf_st} timestamptz={tz_st}\ninf_out={inf_out}\ntz_out={tz_out}"
    );
}

/// 方案 B 审计补充探针（2026-10-21）：PG 文档分母下四个高频 SELECT 语法项，
/// 判定 DF 55 透传能力（本地无改写代码，只能实测）：
/// LATERAL / DISTINCT ON / GROUPS 帧 / WITH ORDINALITY。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_docs_audit_select_syntax_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    let (lat_st, lat_out) = probe(
        &router,
        "select a, b from (values (1),(2)) t(a), lateral (select a + 1 as b) l",
    )
    .await;
    let (don_st, don_out) = probe(
        &router,
        "select distinct on (a) a, b from (values (1,10),(1,20),(2,30)) t(a,b) order by a, b desc",
    )
    .await;
    let (grp_st, grp_out) = probe(
        &router,
        "select sum(x) over (order by x groups between 1 preceding and current row) from (values (1),(2),(3)) t(x)",
    )
    .await;
    let (ord_st, ord_out) = probe(
        &router,
        "select * from unnest(array[10,20]) with ordinality",
    )
    .await;

    eprintln!("AUDIT lateral={lat_st} distinct_on={don_st} groups_frame={grp_st} ordinality={ord_st}\nlateral_out={lat_out}\ndon_out={don_out}\ngrp_out={grp_out}\nord_out={ord_out}");
}

/// 审计否定项复核探针（2026-10-21，用户点名复核）：把审计里凭"未搜到"定罪的
/// 五项做实测——TABLESAMPLE/INHERITS/EXCLUSION/RULE/PL-pgSQL。口径同 probe：
/// Ok/Err 都是有效证据（Err=不支持直证），不许挂死。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_docs_audit_negative_cells_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    let setup = [
        "CREATE TABLE neg_parent (a int)",
        "CREATE TABLE neg_sample (x int)",
    ];
    for sql in setup {
        run(&router, sql).await.unwrap_or_else(|e| panic!("setup 失败 [{sql}]: {e}"));
    }

    let (ts_st, ts_out) = probe(&router, "select * from neg_sample tablesample system (10)").await;
    let (inh_st, inh_out) = probe(&router, "CREATE TABLE neg_child (b int) INHERITS (neg_parent)").await;
    let (exc_st, exc_out) = probe(
        &router,
        "CREATE TABLE neg_excl (a int, EXCLUDE (a WITH =))",
    )
    .await;
    let (rule_st, rule_out) = probe(
        &router,
        "CREATE RULE neg_rule AS ON INSERT TO neg_parent DO INSTEAD NOTHING",
    )
    .await;
    let (pl_st, pl_out) = probe(
        &router,
        "CREATE FUNCTION neg_pl() RETURNS int AS $$ BEGIN RETURN 1; END $$ LANGUAGE plpgsql",
    )
    .await;
    // 对照：行构造器（与复合类型区分——ROW 比较若通，说明 row 表达式≠复合类型 DDL）
    let (row_st, row_out) = probe(&router, "select row(1,2) = row(1,2)").await;

    eprintln!(
        "NEG tablesample={ts_st} inherits={inh_st} exclusion={exc_st} rule={rule_st} plpgsql={pl_st} rowctor={row_st}\n\
         ts_out={ts_out}\ninh_out={inh_out}\nexc_out={exc_out}\nrule_out={rule_out}\npl_out={pl_out}\nrow_out={row_out}"
    );
}

/// 否定项语义复核探针（2026-10-21 第二轮）：第一轮发现 TABLESAMPLE/
/// INHERITS/PL-pgSQL 的 DDL 都"执行成功"，本测试区分"真语义"与"静默忽略"。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_docs_audit_negative_semantics_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // —— INHERITS：BATCH-115 决策留档（**不改**）——继承需要行存储的表族
    // 扫描；拒绝会级联破语料 4 文件 19 条 statement-ok（PG 真值）+ `b_star*`
    // 表族查询 + cluster/rowsecurity 夹具链——须与 plan65/66 语料线协调后
    // 真实现或语料改 error。本探针钉住**现状**（静默：语法接受、子表无父
    // 列、父表不含子行），实现落地时翻转。
    run(&router, "CREATE TABLE sem_p (a int)")
        .await
        .expect("普通建表应成功");
    let (inh_ddl_st, inh_ddl_out) = probe(
        &router,
        "CREATE TABLE sem_c (b int) INHERITS (sem_p)",
    )
    .await;
    run(&router, "INSERT INTO sem_p VALUES (1)").await.expect("insert parent");
    // sem_c 是静默 INHERITS 的产物 = 无父列的普通表——b 列可写（现状语义）
    run(&router, "INSERT INTO sem_c VALUES (3)").await.expect("insert child");
    let (pc_st, pc_out) = probe(&router, "select count(*) from sem_p").await;
    let (cc_st, cc_out) = probe(&router, "select count(*) from sem_c").await;
    let (ac_st, ac_out) = probe(&router, "select a, b from sem_c").await;

    // —— PL/pgSQL 可执行性：建函数后真正 SELECT（D 项已落地，解释执行）——
    run(
        &router,
        "CREATE FUNCTION neg_pl() RETURNS int AS $$ BEGIN RETURN 1; END $$ LANGUAGE plpgsql",
    )
    .await
    .expect("create plpgsql func");
    let call_rows = rows(&router, "select neg_pl()").await;
    let (call_st, call_out) = ("ok".to_string(), format!("{call_rows:?}"));

    // —— TABLESAMPLE：BATCH-115 诚实拒绝（此前静默零采样 0/10/100 全返回
    // 全量；真采样需要存储层随机行抽取接口）——
    run(&router, "CREATE TABLE sem_ts (x int)").await.expect("create sem_ts");
    run(&router, "INSERT INTO sem_ts SELECT * FROM generate_series(1,1000)")
        .await
        .expect("insert 1000");
    let (smp_st, smp_out) = probe(&router, "select count(*) from sem_ts tablesample system (10)").await;

    // —— EVENT TRIGGER 直探（PG DDL 事件触发器）——
    let (ev_st, ev_out) = probe(
        &router,
        "CREATE EVENT TRIGGER sem_et ON ddl_command_start EXECUTE FUNCTION neg_pl()",
    )
    .await;

    eprintln!(
        "SEM inh_ddl={inh_ddl_st} plpgsql_call={call_st} sample={smp_st} event_trigger={ev_st}\n\
         inh_out={inh_ddl_out}\npc_out={pc_out}\ncc_out={cc_out}\nac_out={ac_out}\ncall_out={call_out}\n\
         smp_out={smp_out}\nev_out={ev_out}"
    );

    // —— 已验项硬断言 ——
    // INHERITS：现状钉住（静默零语义——语法接受、子表无父列、父表不含子行）。
    // 决策留档见 route.rs reject_tablesample 注（拒绝会破语料 4 文件 19 条
    // PG 真值 statement-ok + 表族查询级联，须与语料线协调）。
    assert_eq!(inh_ddl_st, "ok", "INHERITS 现状=语法接受（静默），实测: {inh_ddl_out}");
    assert!(ac_out.contains("does not exist"), "子表应无继承列，实测: {ac_out}");
    assert!(pc_out.contains("1,") && cc_out.contains("1,"), "父子各 1 行且互不继承，实测: {pc_out} | {cc_out}");
    // PL/pgSQL：D 项已落地——函数登记且可被 SELECT 解释执行返回 1（不再 Invalid function）
    assert_eq!(
        call_rows,
        vec!["?=1".to_string()],
        "plpgsql 函数应返回 1，实测: {call_rows:?}"
    );
    // EVENT TRIGGER：解析层拒绝（PG DDL 事件触发器缺席）
    assert!(ev_out.contains("EVENT"), "EVENT TRIGGER 应被解析器拒绝，实测: {ev_out}");
}

/// TABLESAMPLE 判别探针（2026-10-21）：SYSTEM 是块级采样，单块表可能全选；
/// BERNOULLI 按行采样，10% of 1000 ≈ 100 行才是真采样，1000 = 静默忽略。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tablesample_bernoulli_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    run(&router, "CREATE TABLE bern (x int)").await.expect("create");
    run(&router, "INSERT INTO bern SELECT * FROM generate_series(1,1000)")
        .await
        .expect("insert");

    let (b10, o10) = probe(&router, "select count(*) from bern tablesample bernoulli (10)").await;
    let (b100, o100) = probe(&router, "select count(*) from bern tablesample bernoulli (100)").await;
    let (b0, o0) = probe(&router, "select count(*) from bern tablesample bernoulli (0)").await;
    eprintln!("BERN b10={b10} b100={b100} b0={b0}\no10={o10}\no100={o100}\no0={o0}");

    // —— BATCH-115 翻转：TABLESAMPLE 应诚实拒绝（此前静默零采样 0/10/100
    // 全返回 1000 行；真采样需要存储层随机行抽取接口，列存形态未暴露）——
    for (st, out, pct) in [(&b0, &o0, 0), (&b10, &o10, 10), (&b100, &o100, 100)] {
        assert_eq!(
            st, "err",
            "TABLESAMPLE({pct}) 应诚实拒绝（BATCH-115）: {out}"
        );
        assert!(
            out.contains("TABLESAMPLE is not supported"),
            "拒绝消息应指向 TABLESAMPLE({pct}): {out}"
        );
    }
}

/// C-2（2026-10-21）端到端探针：JSONB/数组 包含谓词的倒排/ZoneMap 索引选择接线。
///
/// 验证：① `j @> '...'`（`json_contains`）与 `j ? 'k'`（`jsonb_exists`）经
/// `df_jsonop` 改写后，在 `route`→`scan_impl` 全链路正确执行（功能正确）；
/// ② `scan_impl` 经 `build_inverted_index_selections` 识别并把选择携带进
/// `PksScanExec`（EXPLAIN 可见，单测 `inverted_index_selection_tests` 已钉死
/// 识别逻辑）。本探针钉功能正确性，确保改写+执行不被 C-2 接线破坏。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_docs_audit_c2_inverted_index_selection_probe() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    for sql in [
        "CREATE TABLE c2t (id int, j json)",
        "INSERT INTO c2t VALUES (1, '{\"a\":1,\"b\":2}')",
        "INSERT INTO c2t VALUES (2, '{\"c\":3}')",
        "INSERT INTO c2t VALUES (3, '{\"a\":1,\"c\":3}')",
    ] {
        run(&router, sql)
            .await
            .unwrap_or_else(|e| panic!("setup 失败 [{sql}]: {e}"));
    }

    // —— `j @> '{"a":1}'`：命中 id=1 与 id=3（顶层含键 a 且值 1）——
    let mut at_rows = rows(&router, "SELECT id FROM c2t WHERE j @> '{\"a\":1}'").await;
    at_rows.sort();
    assert_eq!(
        at_rows,
        vec!["id=1".to_string(), "id=3".to_string()],
        "jsonb @> '{{\"a\":1}}' 应命中 id=1,3，实测: {at_rows:?}"
    );

    // —— `j ? 'a'`：顶层键 a 存在 → id=1 与 id=3 ——
    let mut q_rows = rows(&router, "SELECT id FROM c2t WHERE j ? 'a'").await;
    q_rows.sort();
    assert_eq!(
        q_rows,
        vec!["id=1".to_string(), "id=3".to_string()],
        "jsonb ? 'a' 应命中 id=1,3，实测: {q_rows:?}"
    );

    // —— 否定项：无任何列含键 z → 0 行（确认选择不误伤正确结果）——
    let none = rows(&router, "SELECT id FROM c2t WHERE j ? 'z'").await;
    assert!(none.is_empty(), "jsonb ? 'z' 应 0 行，实测: {none:?}");

    // —— 反向：不产生选择时不改变结果（非 JSON 列不受影响已由单测覆盖）——
    let all = rows(&router, "SELECT id FROM c2t WHERE id > 0").await;
    assert_eq!(all.len(), 3, "id>0 应 3 行，实测: {all:?}");
}
