//! cost_routing_tests（自 router.rs 内联块外置，内容 1:1）。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

/// 建 users 表（id=PK, status=indexed, name=普通）+ 3 行数据（小表，count < ROW_THRESHOLD）。
async fn setup() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("create_table");

    // 插入 3 行数据
    let storage = db.storage();
    for i in 1..=3i64 {
        let data = HashMap::from([
            ("id".to_string(), json!(i)),
            ("status".to_string(), json!("active")),
            ("name".to_string(), json!(format!("user{i}"))),
        ]);
        storage.insert("users", i, data).expect("insert");
    }

    db
}

/// B47 探针：DROP TABLE 后幽灵行检查（delete/10000 差集溯源）
/// 双向撕裂统一根因候选：第二轮 INSERT（新表）从 pk=2347 起撞键
/// ——新表空表不撞键，撞的是 DROP 未清的幽灵行。
#[tokio::test]
async fn b47_probe_drop_table_ghost_rows() {
    use crate::auth::{Principal, scope_principal};
    use crate::entity::{EntityDef, FieldDef, FieldType};
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "g".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }).expect("create");
    let router = PksSqlRouter::new(Arc::clone(&db));
    let exec = |sql: &'static str| {
        scope_principal(Some(Principal::super_admin("b47")), async { router.execute(sql).await })
    };
    // 批量写入 100 行（触发批量通道），然后 DROP + 重建 + 单行 INSERT 同 pk
    for i in 0..100 {
        exec(Box::leak(format!("INSERT INTO g VALUES ({i}, {i})").into_boxed_str())).await.expect("ins");
    }
    exec("DROP TABLE g").await.expect("drop");
    db.create_table(EntityDef {
        table_name: "g".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }).expect("recreate");
    let r = exec("INSERT INTO g VALUES (5, 55)").await;
    eprintln!("B47-GHOST 重插同 pk 结果: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
    assert!(r.is_ok(), "新表重插 pk=5 必须成功（空表无幽灵行）: {r:?}");
    let rows = exec("SELECT pk, v FROM g").await.expect("rows");
    eprintln!("B47-GHOST 全表: {}", route_rows(&rows));
    // COUNT 双跑：同一 SQL 第二次（AST/执行缓存命中路径）vs 不同形 SQL
    let c1 = exec("SELECT COUNT(*) FROM g").await.expect("c1");
    eprintln!("B47-GHOST count(*) #1: {}", route_rows(&c1));
    // 变体查询撤注：WHERE pk>=0 形态踩空表 non-nullable 既有怪癖
    // （Arrow InvalidArgumentError，与幽灵行无关，不在此混淆断言）
    // 存储侧直查绕过 DF：用 SUM 聚合替代 COUNT 对比
    let s1 = exec("SELECT SUM(1) FROM g").await.expect("s1");
    eprintln!("B47-GHOST SUM(1): {}", route_rows(&s1));
}

/// B45 探针：重复主键 INSERT 报错后的半程写入检查
/// （index/delete/10000 残留行非确定性——全量跑 5184/单文件 5171——
/// 假设：Duplicate primary key 报错时行已入 storage 未回滚）
#[tokio::test]
async fn b45_probe_dup_pk_insert_rollback() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    })
    .expect("create_table");
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    // RBAC fail-closed：与 runner 同模式 super_admin 执行（探针测回滚非权限）
    let exec = |sql: &'static str| {
        scope_principal(Some(Principal::super_admin("b45-probe")), async {
            router.execute(sql).await
        })
    };

    exec("INSERT INTO t VALUES (1, 'a')").await.expect("insert1");
    let r = exec("INSERT INTO t VALUES (1, 'dup')").await;
    eprintln!("B45-DUP insert2 result: {:?}", r.as_ref().map(|_| "Ok(?)").map_err(|e| e.to_string()));
    let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count");
    eprintln!("B45-DUP count after dup insert: {}", route_rows(&cnt));
    // 重复插入 10 次放大信号
    for _ in 0..10 {
        let _ = exec("INSERT INTO t VALUES (1, 'dup')").await;
    }
    let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count2");
    eprintln!("B45-DUP count after 11 dup inserts: {}", route_rows(&cnt));

    // B45 关键场景：多值行 INSERT 批次，批内与已有行冲突——冲突点之后
    // 的同批新行（3,4,5）是否落库（半程写入检查；语料 delete/10000 的
    // INSERT 均为多值行形态，残留 51 行的强嫌疑路径）
    let r = exec("INSERT INTO t VALUES (3,'c'),(1,'dup'),(4,'d'),(5,'e')").await;
    eprintln!("B45-BATCH mixed insert result: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
    let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count3");
    let n = match &cnt {
        RouteResult::Dsqp(r) => r.data.first().and_then(|m| m.values().next().cloned()).and_then(|v| v.as_i64()),
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            use datafusion::arrow::array::AsArray;
            b.first().and_then(|batch| batch.column(0).as_primitive::<datafusion::arrow::datatypes::Int64Type>().iter().next().flatten())
        }
        _ => None,
    };
    // BATCH-45 断言①（缓存污染修复）：失败写语句后的 SELECT 不得命中
    // 失效前快照——无论半程写入语义如何裁决，读到的必须是存储实时状态
    assert!(n.is_some(), "count(*) 必须可解出数值: {cnt:?}");
    eprintln!("B45-BATCH count after mixed batch = {n:?}（缓存修复后=存储实态）");

    // BATCH-47 断言②（语句原子性契约）：混合批撞键报错后 pk 集必须不变。
    // B47 修正：原"半程写入 count=4"系算术归因错误（4=1+后续干净批 3 行，
    // 读数时机混淆）；缓存修复后实时 count=1。原子性钉死为契约防回归。
    let pks = exec("SELECT pk FROM t").await.expect("pk-set");
    let pk_set: Vec<String> = match &pks {
        RouteResult::Dsqp(r) => r
            .data
            .iter()
            .map(|m| {
                m.values()
                    .next()
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            })
            .collect(),
        other => vec![route_rows(other)],
    };
    eprintln!("B47-ATOMIC pk set after mixed-batch error: {pk_set:?}");
    assert_eq!(
        pk_set,
        vec!["1".to_string()],
        "混合批报错后 pk 集必须保持 [1]（语句原子性）: {pk_set:?}"
    );

    // 场景 B：无冲突大批（应全落）
    let r = exec("INSERT INTO t VALUES (10,'x'),(11,'y'),(12,'z')").await;
    eprintln!("B45-BATCH clean batch result: {:?}", r.as_ref().map(|_| "Ok").map_err(|e| e.to_string()));
    let cnt = exec("SELECT COUNT(*) FROM t").await.expect("count4");
    eprintln!("B45-BATCH count after clean batch (期望随上一步结果): {}", route_rows(&cnt));
}

/// BATCH-44 探针：sqlite mismatch 三形态引擎行为实证
/// （slt-ledger-night-sqlite 明细的三个 top 模板，引擎返回 vs SQLite 语义）
#[tokio::test]
async fn b44_probe_sqlite_mismatch_forms() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(EntityDef {
        table_name: "tab0".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "col0".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "col1".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "col2".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "col3".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "col4".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "col5".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    })
    .expect("create_table");
    let storage = db.storage();
    // slt_good_0.test 的真实 tab0 全 10 行（index/random/10 语料原数据）
    let rows: [(i64, f64, &str, i64, f64, &str); 10] = [
        (698, 169.42, "apdbu", 431, 316.15, "sqvis"),
        (538, 676.36, "fuqeu", 514, 685.97, "bgwrq"),
        (90, 205.26, "yrrzx", 123, 836.88, "kpuhc"),
        (620, 864.8, "myrdv", 877, 820.98, "oxkuv"),
        (754, 677.3, "iofrg", 67, 665.49, "bzqba"),
        (107, 710.19, "lhfro", 286, 504.28, "kwwsg"),
        (904, 193.16, "eozui", 48, 698.55, "ejyzs"),
        (606, 650.64, "ovmce", 417, 962.43, "dvkbh"),
        (535, 18.11, "ijika", 630, 489.63, "hpnyu"),
        (501, 776.40, "cvygg", 725, 75.5, "etlyv"),
    ];
    for (i, (c0, c1, c2, c3, c4, c5)) in rows.into_iter().enumerate() {
        let data = HashMap::from([
            ("pk".to_string(), json!(i as i64)),
            ("col0".to_string(), json!(c0)),
            ("col1".to_string(), json!(c1)),
            ("col2".to_string(), json!(c2)),
            ("col3".to_string(), json!(c3)),
            ("col4".to_string(), json!(c4)),
            ("col5".to_string(), json!(c5)),
        ]);
        storage.insert("tab0", i as i64, data).expect("insert");
    }
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));

    // 形态 1：一元加列引用（+col 恒等；本测试 tab0 10 行全非空 → 10 行；
    // 语料 pinned 期望"3 行"系生成器环境行数，B44 台账已归语料错）
    // BATCH-49：探针升级为值断言（SQLite 实跑口径逐形态钉死）
    let r = router
        .execute("SELECT ALL col2 FROM tab0 WHERE + col0 IS NOT NULL")
        .await
        .expect("exec1");
    let p1 = route_rows(&r);
    eprintln!("B44-P1 routes={:?} rows={}", route_kind(&r), p1);
    assert!(p1.starts_with("10 rows: "), "P1 +col0 IS NOT NULL 恒真 → 10 行: {p1}");

    // 形态 2：NOT NULL IS NOT NULL（NOT(false)=true → 全表 10 行；
    // sqlparser 树根=NOT，见 parser.rs b44 探针的 AST 断言）
    let r = router
        .execute("SELECT col2 AS col2 FROM tab0 WHERE NOT NULL IS NOT NULL")
        .await
        .expect("exec2");
    let p2 = route_rows(&r);
    eprintln!("B44-P2 routes={:?} rows={}", route_kind(&r), p2);
    assert!(p2.starts_with("10 rows: "), "P2 NOT(NULL IS NOT NULL)=true → 全表: {p2}");

    // 形态 3：IN (+col0) 一元加在 IN 列表（逐行 col3 IN 同行 col0；
    // 10 行数据无 col3==col0 → 0 行）
    let r = router
        .execute("SELECT col5 FROM tab0 WHERE (col3) IN (+col0)")
        .await
        .expect("exec3");
    let p3 = route_rows(&r);
    eprintln!("B44-P3 routes={:?} rows={}", route_kind(&r), p3);
    assert!(p3.starts_with("0 rows"), "P3 无 col3==col0 行 → 0 行: {p3}");

    // 形态 4：NOT BETWEEN NULL（三值逻辑：99>=NULL=NULL，NULL AND false=false
    // → NOT→true 仅 col1<99 行命中；SQLite 实跑=1 行 hpnyu）
    let r = router
        .execute("SELECT col5 FROM tab0 WHERE ( 99 ) NOT BETWEEN ( NULL ) AND col1")
        .await
        .expect("exec4");
    let p4 = route_rows(&r);
    eprintln!("B44-P4 routes={:?} rows={}", route_kind(&r), p4);
    assert!(
        p4.starts_with("1 rows: ") && p4.contains("hpnyu"),
        "P4 仅 col1=18.11 行（NULL AND false=false → true）→ 1 行 hpnyu: {p4}"
    );

    // 形态 5：拆解 BETWEEN 本体（99 BETWEEN NULL AND 18.11 → NULL AND false
    // =false 排除；其余 NULL AND true=NULL 排除 → 0 行）
    let r = router
        .execute("SELECT col5 FROM tab0 WHERE 99 BETWEEN ( NULL ) AND col1")
        .await
        .expect("exec5");
    let p5 = route_rows(&r);
    eprintln!("B44-P5 routes={:?} rows={}", route_kind(&r), p5);
    assert!(p5.starts_with("0 rows"), "P5 BETWEEN NULL 无 true 行: {p5}");

    // 形态 6：纯三值 OR（NULL OR col0>900：仅 904 行 true，其余 NULL → 1 行）
    let r = router
        .execute("SELECT col5 FROM tab0 WHERE NULL OR col0 > 900")
        .await
        .expect("exec6");
    let p6 = route_rows(&r);
    eprintln!("B44-P6 routes={:?} rows={}", route_kind(&r), p6);
    assert!(
        p6.starts_with("1 rows: ") && p6.contains("ejyzs"),
        "P6 仅 col0=904 行 → 1 行 ejyzs: {p6}"
    );

    // 形态 7-12：六族引擎 bug 候选（SQLite 逐值对比，B44 深挖）
    let probes: [(&str, &str); 6] = [
        ("P7-6421a131", "SELECT ALL - col0, col2 AS col0 FROM tab0 WHERE - 64 NOT BETWEEN NULL AND - - col0 * + - 25 + + 96"),
        ("P8-eaadc6b2", "SELECT - col3 col2, col5 FROM tab0 AS cor0 WHERE NOT ( NOT col5 IS NOT NULL )"),
        ("P9-1774b201", "SELECT ALL - ( - 24 ) + - 10 + - 36 + + col3 AS col0, col2 col1 FROM tab0 AS cor0 WHERE NOT - 1 BETWEEN - col0 AND - col3 * 26"),
        ("P10-3e5b7a20", "SELECT ALL + 98, col2 FROM tab0 WHERE NOT + 56 >= col0"),
        ("P11-c28bfbaa", "SELECT CAST ( NULL AS INTEGER ), col2 AS col2 FROM tab0 AS cor0 WHERE NULL IS NULL"),
        ("P12-599841a1", "SELECT ALL col2 AS col0, + 24 AS col4 FROM tab0 WHERE NULL IS NULL"),
    ];
    for (tag, sql) in probes {
        let r = router.execute(sql).await.expect(tag);
        eprintln!("B44-{tag} routes={:?} rows={}", route_kind(&r), route_rows(&r));
    }
}

fn route_kind(r: &RouteResult) -> String {
    match r {
        RouteResult::Dsqp(_) => "Dsqp".to_string(),
        RouteResult::DataFusion(_) => "DataFusion".to_string(),
        other => format!("{other:?}").chars().take(30).collect(),
    }
}

fn route_rows(r: &RouteResult) -> String {
    match r {
        RouteResult::Dsqp(resp) => {
            let n = resp.data.len();
            let sample: Vec<String> = resp
                .data
                .iter()
                .take(12)
                .map(|m| {
                    m.values()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect();
            format!("{n} rows: {sample:?}")
        }
        RouteResult::DataFusion(batches) => {
            use datafusion::arrow::util::pretty::pretty_format_batches;
            let n: usize = batches.iter().map(|b| b.num_rows()).sum();
            let pretty = pretty_format_batches(batches)
                .map(|s| s.to_string().replace('\n', " || "))
                .unwrap_or_else(|e| format!("fmt err {e}"));
            format!("{n} rows: {pretty}")
        }
        _ => "?".to_string(),
    }
}

/// 探针 4（2026-09-13）：inf 字符串 cast 缺陷复现——
/// `INSERT INTO floats VALUES ('INF')` 入 FLOAT 列后 `WHERE f='inf'::FLOAT`
/// 查不到行（infinity_test 8 条）。两段嫌疑：①INSERT 链 'INF' 字符串→F64
/// 落库形态；②WHERE 'inf'::FLOAT 字面量 cast。DuckDB 语义：两者都产生
/// f64::INFINITY，等值命中。
/// f64::INFINITY，等值命中。
#[tokio::test]
async fn probe_write_header_option() {
    // 探针（2026-09-13）：DF COPY TO CSV 的 OPTIONS ('format.has_header'
    // 'true') 是否真写 header 行——write_header_default 语料链定位。
    let native = datafusion::prelude::SessionContext::new();
    native
        .sql("CREATE TABLE t(a INTEGER) AS VALUES (1), (2)")
        .await
        .expect("create");
    // DF 语法不允许 CTAS+INSERT 混用，直接用 VALUES 建表再 COPY
    // 三形态对比定位：哪个 OPTIONS 形态导致文件未写
    for (tag, opt_sql) in [
        ("no-options", "COPY (SELECT 1 AS a) TO 'probe_a.csv'"),
        (
            "delimiter-only",
            "COPY (SELECT 1 AS a) TO 'probe_b.csv' OPTIONS ('format.delimiter' '|')",
        ),
        (
            "with-header",
            "COPY (SELECT 1 AS a) TO 'probe_c.csv' STORED AS CSV OPTIONS ('format.has_header' 'true')",
        ),
    ] {
        let _ = std::fs::remove_file(format!("probe_{tag}.csv"));
        match native.sql(opt_sql).await {
            Err(e) => eprintln!("PROBE3 {tag}: ERR {e}"),
            Ok(_) => {
                let body = std::fs::read_to_string(format!("probe_{tag}.csv"))
                    .unwrap_or_else(|e| format!("READ-ERR {e}"));
                eprintln!("PROBE3 {tag}: OK content={body:?}");
            }
        }
    }
}

/// 探针 4（2026-09-13）：write_header_default 链——COPY TO WITH (DELIMITER
/// '\t', HEADER 0) 写出无 header 文件（1, 2, NULL-empty），read header=0
/// 应得 3 行（1, 2, NULL）。定位当前实现实际输出。
#[tokio::test]
async fn probe_write_header_chain() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "create table t (a integer)",
        "insert into t values (1),(2),(NULL)",
        "COPY t TO 'target/probe_wh.tsv' WITH (DELIMITER '\t')",
    ] {
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(sql).await },
        )
        .await
        .expect("setup");
    }
    eprintln!(
        "PROBE-FILE={}",
        std::fs::read_to_string("target/probe_wh.tsv")
            .unwrap_or_else(|e| format!("ERR {e}"))
    );
    let out = router
        .execute_rows("select * from read_csv_auto('target/probe_wh.tsv', header = 0)")
        .await
        .expect("read");
    eprintln!("PROBE-READ rows={} {:?}", out.len(), out);
    // DuckDB COPY TO 默认写 header（write_header_default.test pinned：a,1,2,NULL
    // 4 行——header a 作为数据行 + 1, 2 + NULL 空行）
    assert_eq!(out.len(), 4, "expected 4 rows (header a + 1, 2 + NULL)");
    // 列名对齐 DuckDB 无 header 自动命名：column0（0 基，read_csv_table_fn.rs
    // 命名规则注释——arrow infer 旧 1 基 column_1 已改）。JSON 值序列化：
    // 字符串带引号，NULL → null。
    assert_eq!(
        out.iter()
            .map(|r| r.get("column0").map(|v| v.to_string()).unwrap_or_default())
            .collect::<Vec<_>>(),
        vec!["\"a\"", "\"1\"", "\"2\"", "null"],
        "read should return 4 rows: a, 1, 2, null (header as data)"
    );
}

/// 回归（BATCH-11，2026-09-21）：runner 双 apply_record 吞错修复的引擎侧
/// 半边锚点——`create table t1 (a bit)` 必须真实建表成功（BIT→String 映射），
/// select 可查回行。此前 BIT 落 `_ => Err` → CREATE 报错被 runner 吞成
/// 假 ok → 表不存在级联。本测试直连 router 全链（parse→route→create_table）。
#[tokio::test]
async fn regression_mysql_bit_create_and_select() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "drop table if exists t1",
        "create table t1 (a bit)",
        "insert into t1 values ('1')",
    ] {
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("regress")),
            async { router.execute(sql).await },
        )
        .await
        .expect("setup sql should succeed");
    }
    assert!(
        db.get_entity("t1").is_some(),
        "BIT 列建表后表必须存在于 entity_graph"
    );
    let rows = router
        .execute_rows("select * from t1")
        .await
        .expect("select on bit table");
    assert_eq!(rows.len(), 1, "insert 的行必须可查回");
}

/// 回归（BATCH-11，2026-09-21）：MySQL PARTITION BY DDL 全链——四级
/// fallback 解析后 router 必须真实建表（分区降级单表语义）。
/// 此前三方言全拒 → stmt=None 落 DF → DF 拒收 → 表建不出级联。
#[tokio::test]
async fn regression_mysql_partition_ddl_creates_table() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "drop table if exists t1",
        "create table t1 (a bit not null) partition by key (a)",
    ] {
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("regress")),
            async { router.execute(sql).await },
        )
        .await
        .expect("partition DDL 应降级建表成功");
    }
    assert!(
        db.get_entity("t1").is_some(),
        "PARTITION BY KEY 建表后表必须存在于 entity_graph"
    );
}

/// 探针 5（2026-09-14）：HEADER 0 全链——写端文件字节 + 读端行数一锤定音。
/// `COPY t TO ... WITH (DELIMITER '\t', HEADER 0)` 须落盘无 header 文件
/// （3 行：1, 2, NULL-empty），`read_csv_auto(..., header = 0)` 须得 3 行。
#[tokio::test]
async fn probe_write_header_zero_chain() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "create table t (a integer)",
        "insert into t values (1),(2),(NULL)",
        "COPY t TO 'target/probe_wh0.tsv' WITH (DELIMITER '\t', HEADER 0)",
    ] {
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(sql).await },
        )
        .await
        .expect("setup");
    }
    let file = std::fs::read_to_string("target/probe_wh0.tsv").expect("file exists");
    eprintln!("PROBE-FILE-BYTES={file:?}");
    assert!(
        !file.starts_with('a'),
        "HEADER 0 must not write header line, got {file:?}"
    );
    let out = router
        .execute_rows("select * from read_csv_auto('target/probe_wh0.tsv', header = 0)")
        .await
        .expect("read");
    eprintln!("PROBE-READ rows={} {:?}", out.len(), out);
    assert_eq!(out.len(), 3, "expected 3 rows, got {out:?}");
}

/// 探针 6（2026-09-15）：header 列名错位族——no_header.csv 无 header，
/// DuckDB 自动列名 column0/column1（0 起），arrow infer 生成 column_1
/// （1 起）——SELECT column0 的实际行为定位。
#[tokio::test]
async fn probe_header_column_naming() {
    let path =
        "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/no_header.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-HCN SKIP: corpus data not found");
        return;
    }
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "CREATE TABLE test AS SELECT * FROM read_csv_auto('F:/datachain/pks-corpus/external/duckdb-data/csv/auto/no_header.csv')",
    ] {
        let out = crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(sql).await },
        )
        .await;
        eprintln!("PROBE-HCN stmt out={out:?}");
    }
    let rows = router
        .execute_rows("SELECT * FROM test")
        .await
        .expect("select all");
    eprintln!("PROBE-HCN select-all rows={rows:?}");
    let by_name = router
        .execute_rows("SELECT column0 FROM test")
        .await;
    eprintln!("PROBE-HCN select-column0={by_name:?}");
    // 时间提升链实证：t 列应 Time64 → typeof TIME
    let tpath = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/time_date_timestamp.csv";
    if std::path::Path::new(tpath).is_file() {
        let ctas_t = format!(
            "CREATE TABLE td AS SELECT * FROM read_csv_auto('{tpath}')"
        );
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(&ctas_t).await },
        )
        .await
        .expect("ctas td");
        let types = router
            .execute_rows("SELECT typeof(t), typeof(d), typeof(ts) FROM td LIMIT 1")
            .await
            .expect("typeof");
        eprintln!("PROBE-HCN td-types={types:?}");
        let vals = router
            .execute_rows("SELECT t, d, ts FROM td ORDER BY a LIMIT 1")
            .await
            .expect("vals");
        eprintln!("PROBE-HCN td-vals={vals:?}");
    }
    // mm-dd-yyyy 形态文件 detect 诊断
    let mpath = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/time_date_timestamp_mm-dd-yyyy.csv";
    if std::path::Path::new(mpath).is_file() {
        let content = std::fs::read_to_string(mpath).unwrap();
        let schema = datafusion::arrow::csv::reader::Format::default()
            .with_header(true)
            .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
            .unwrap()
            .0;
        eprintln!("PROBE-HCN arrow-infer-types={:?}", schema.fields().iter().map(|f| f.data_type().clone()).collect::<Vec<_>>());
        let ctas_m = format!(
            "CREATE TABLE tdm AS SELECT * FROM read_csv_auto('{mpath}')"
        );
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(&ctas_m).await },
        )
        .await
        .expect("ctas tdm");
        let types_m = router
            .execute_rows("SELECT typeof(d), typeof(ts) FROM tdm LIMIT 1")
            .await
            .expect("typeof m");
        eprintln!("PROBE-HCN tdm-types={types_m:?}");
        let vals_m = router
            .execute_rows("SELECT d, ts FROM tdm ORDER BY a LIMIT 1")
            .await
            .expect("vals m");
        eprintln!("PROBE-HCN tdm-vals={vals_m:?}");
    }
}

/// 探针 7（2026-09-15）：normalize_names 族——header `A,B,C` 大写列名，
/// SELECT a/b/c（小写）期望有值，实得全 NULL。锁 CTAS 后表列名形态。
#[tokio::test]
async fn probe_normalize_names() {
    let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/auto/normalize_names_1.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-NN SKIP: corpus data not found");
        return;
    }
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    let ctas = format!(
        "CREATE TABLE test AS SELECT * FROM read_csv_auto('{path}')"
    );
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("probe")),
        async { router.execute(&ctas).await },
    )
    .await
    .expect("ctas");
    let all = router
        .execute_rows("SELECT * FROM test")
        .await
        .expect("select all");
    eprintln!("PROBE-NN all={all:?}");
    let lower = router.execute_rows("SELECT a FROM test").await;
    eprintln!("PROBE-NN select-a={lower:?}");
    let upper = router.execute_rows("SELECT A FROM test").await;
    eprintln!("PROBE-NN select-A={upper:?}");
}

/// 探针 8（2026-09-15）：leading_zeros2——SELECT * 列序错乱（got 逆序）
/// 与前导零数值化定性。
#[tokio::test]
async fn probe_leading_zeros_order() {
    let path = "F:/datachain/pks-corpus/external/duckdb-data/csv/leading_zeros2.csv";
    if !std::path::Path::new(path).is_file() {
        eprintln!("PROBE-LZ SKIP");
        return;
    }
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    let ctas = format!("CREATE TABLE lz2 AS SELECT * FROM read_csv_auto('{path}')");
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("probe")),
        async { router.execute(&ctas).await },
    )
    .await
    .expect("ctas");
    let all = router.execute_rows("SELECT * FROM lz2").await.expect("all");
    eprintln!("PROBE-LZ rows={all:?}");
    let proj = router
        .execute_rows("SELECT comune, codice_regione FROM lz2")
        .await
        .expect("proj");
    eprintln!("PROBE-LZ proj={proj:?}");
}

#[tokio::test]
async fn probe_inf_string_cast() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    for sql in [
        "CREATE TABLE floats(f FLOAT)",
        "INSERT INTO floats VALUES ('INF'), (1), ('-INF')",
    ] {
        crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("probe")),
            async { router.execute(sql).await },
        )
        .await
        .expect("setup");
    }
    // 存储层直读：'INF' 行须归一为 F64(inf)（serde_json 装不下非有限浮点，
    // 落库字符串由读侧按列类型归一——2026-09-13 五点修复的回归锁）
    let rows = db.storage().scan("floats").expect("scan");
    let inf_count = rows
        .iter()
        .filter(|r| matches!(r.get("f").map(|v| v.as_f64()), Some(Some(f)) if f == f64::INFINITY))
        .count();
    assert_eq!(inf_count, 1, "1 inf row expected as F64(inf), got {inf_count}");
    // DF 路径过滤（回归锁：'inf'::FLOAT 字面量下推 + F64(inf) 等值命中）
    let out = router
        .execute_rows("SELECT f FROM floats WHERE f = 'inf'::FLOAT")
        .await
        .expect("select");
    eprintln!("inf filter rows={}", out.len());
    assert_eq!(out.len(), 1, "expected 1 inf row, got {}", out.len());
}

/// 探针 3（2026-09-13）：nulls_small loop2 字典序排序复现——
/// `SELECT NULL i ... UNION ALL SELECT range i FROM range(1000)` 后
/// `ORDER BY i ASC NULLS LAST` 期望 0|1|2|3|4 实得 0|1|10|11|12（字典序）。
/// 嫌疑：NULL 分支使 UNION 类型统一退化为 Utf8，数值列被字符串化。
#[tokio::test]
async fn probe_union_null_stringifies_range() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    let ctas_sql = "CREATE TABLE probe_t2 AS SELECT NULL i, i j FROM range(1000) tbl(i) UNION ALL SELECT range i, range j FROM range(1000)";
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("probe")),
        async { router.execute(ctas_sql).await },
    )
    .await
    .expect("ctas");
    // 回归锁：UNION NULL ∪ Int64 的 CTAS 列类型必须是数值（I64）而非
    // 字符串化——此前 df.schema()（逻辑计划）报 Null 类型落 String 兜底，
    // 排序变字典序（0|1|10|11|12，nulls_small loop2 4 条 mismatch 根因）。
    if let Some(entity) = db.get_entity("probe_t2") {
        let i_ty = entity.fields.iter().find(|f| f.name == "i").unwrap();
        assert_eq!(
            format!("{:?}", i_ty.field_type),
            "I64",
            "UNION NULL∪Int64 column must coerce to I64, got {:?}",
            i_ty.field_type
        );
    }
    let out = router
        .execute_rows("SELECT i FROM probe_t2 ORDER BY i ASC NULLS LAST LIMIT 5")
        .await
        .expect("select");
    let rendered: Vec<String> = out
        .iter()
        .map(|v| {
            v.get("i")
                .map(|x| x.to_string())
                .unwrap_or_else(|| "<missing>".into())
        })
        .collect();
    // 期望数值序 0..4（NULL 排后被 LIMIT 截掉）
    assert_eq!(
        rendered, vec!["0", "1", "2", "3", "4"],
        "numeric order expected; lexicographic indicates Utf8 coercion"
    );
}

/// 端到端探针（2026-09-15 协议二进制化后新增语义锁）：
/// CTAS 灌入走 data_arrow 直灌（2026-09-15 前是 NDJSON 中转）——验证
/// Arrow IPC 编码的 List 列裸 NULL 槽位解码后是否正确存为 CompactValue::Null，
/// 数组行是否保持 Value::Array 形态（不降级为字符串）。覆盖存储层 scan
/// 和 SELECT 出口两条路径。
#[tokio::test]
async fn probe_ctas_null_list_end_to_end() {
    use crate::storage::pks_backend::CompactValue;
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(std::sync::Arc::clone(&db));
    let ctas_sql = "CREATE TABLE probe_tbl AS SELECT [i] l FROM range(1000) tbl(i) UNION ALL SELECT NULL l FROM range(3)";
    crate::auth::scope_principal(
        Some(crate::auth::Principal::super_admin("probe")),
        async { router.execute(ctas_sql).await },
    )
    .await
    .expect("ctas");
    // DSQP 直读（scan 原始形态）
    let storage = db.storage();
    let rows = storage.scan("probe_tbl").expect("scan");
    for (idx, row) in rows.iter().enumerate().take(6) {
        eprintln!("probe idx={idx} key={} l={:?}", row.key, row.get("l"));
    }
    let nulls = rows
        .iter()
        .filter(|r| matches!(r.get("l"), None | Some(CompactValue::Null)))
        .count();
    let arrays = rows
        .iter()
        .filter(|r| {
            matches!(r.get("l"), Some(CompactValue::Json(serde_json::Value::Array(_))))
        })
        .count();
    assert!(
        nulls >= 2,
        "2 bare-NULL rows expected as Null, got {nulls} null / {arrays} arrays (rows={})",
        rows.len()
    );
    // 出口层回归锁：DF 路径 SELECT l（mismatch 的真实路径——ORDER BY 走 DF）。
    // 第 35 轮挂账的"裸 NULL → [null]"缺陷已随 range 转写修复清偿（26/26 全绿），
    // 本断言锁死正确形态：3 行裸 null + 数值数组行，且数组行保持数组不降级字符串。
    let out = router
        .execute_rows("SELECT l FROM probe_tbl ORDER BY l NULLS FIRST")
        .await
        .expect("select");
    let null_count = out
        .iter()
        .filter(|v| matches!(v.get("l"), Some(serde_json::Value::Null) | None))
        .count();
    let array_count = out
        .iter()
        .filter(|v| matches!(v.get("l"), Some(serde_json::Value::Array(_))))
        .count();
    let stray_null_array = out
        .iter()
        .filter(|v| {
            matches!(
                v.get("l"),
                Some(serde_json::Value::Array(a)) if a.len() == 1 && a[0].is_null()
            )
        })
        .count();
    assert_eq!(null_count, 3, "3 bare-NULL rows expected as null");
    assert_eq!(array_count, 1000, "1000 [i] array rows expected");
    assert_eq!(
        stray_null_array, 0,
        "no [null] single-element arrays may appear (regression of round-35 defect)"
    );
}

#[tokio::test]
async fn should_route_pk_hit_to_dsqp() {
    let db = setup().await;
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 命中 PK 等值 → DSQP（即使表行数 > ROW_THRESHOLD）
    let req = DsqpRequest {
        table: "users".to_string(),
        operation: DsqpOperation::Select,
        filters: vec![("id".to_string(), json!(1))].into_iter().collect(),
        ..Default::default()
    };

    assert!(router.should_route_to_dsqp(&req));
}

/// 探针（2026-09-13，第 35 轮挂账的 list 裸 NULL → [null] 缺陷定位；
/// 2026-09-15 起为历史语境——CTAS 灌入已改 data_arrow 直灌，不再走
/// NDJSON 中转，本探针仅锁 arrow-json writer 库行为）：
/// arrow-json writer 对 List 列 null 槽位输出字段缺失 `{}`（非 `"l":null`）。
/// 若未来重新引入 JSON 中转路径，此行为约束读回侧缺列 → DSQP null 语义。
#[tokio::test]
async fn probe_ctas_ndjson_null_list_encoding() {
    use datafusion::arrow::array::{Int64Array, ListArray};
    use datafusion::arrow::buffer::{NullBuffer, OffsetBuffer};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::json::writer::WriterBuilder as JsonWriterBuilder;
    use datafusion::arrow::record_batch::RecordBatch;

    // 构造 l 列：[[0], [1], [null], null]——裸 NULL 行 + [NULL] 元素数组行
    let l = {
        use datafusion::arrow::array::{Int64Array, ListArray};
        use datafusion::arrow::buffer::{NullBuffer, OffsetBuffer};
        let values = Int64Array::from(vec![Some(0), Some(1), None]);
        let offsets = OffsetBuffer::new(vec![0i32, 1, 2, 3, 3].into());
        let field = datafusion::arrow::datatypes::Field::new(
            "item",
            datafusion::arrow::datatypes::DataType::Int64,
            true,
        );
        ListArray::new(
            Arc::new(field),
            offsets,
            Arc::new(values),
            Some(NullBuffer::from(vec![true, true, true, false])),
        )
    };
    let schema = Arc::new(Schema::new(vec![Field::new(
        "l",
        DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
        true,
    )]));
    let batch = RecordBatch::try_new(schema, vec![Arc::new(l)]).expect("batch");

    let mut buf = Vec::new();
    let mut writer = JsonWriterBuilder::new()
        .build::<_, datafusion::arrow::json::writer::LineDelimited>(&mut buf);
    writer.write_batches(&[&batch]).expect("write");
    let ndjson = String::from_utf8(buf).expect("utf8");
    let lines: Vec<&str> = ndjson.lines().collect();
    assert_eq!(lines.len(), 4, "4 rows expected: {ndjson}");
    // 行为锁（2026-09-13 定位结论）：arrow-json writer 对裸 NULL 槽位输出
    // 字段缺失 `{}`（不是 "l":null）——CTAS 落库侧缺列 → DSQP null 语义，
    // 正确性由端到端探针 probe_ctas_null_list_end_to_end 锁定；本探针只锁
    // writer 原始行为（[NULL] 元素数组行输出 "[null]" 数组、裸 NULL 行无键）。
    assert!(
        lines.iter().any(|l| l.trim() == "{}"),
        "bare NULL row serializes as field-missing {{}}: {ndjson}"
    );
    assert!(
        lines.iter().any(|l| l.contains("[null]")),
        "[NULL] element row should serialize as [null], got: {ndjson}"
    );
}

#[tokio::test]
async fn should_route_indexed_hit_to_dsqp() {
    let db = setup().await;
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 命中 indexed 等值 → DSQP
    let req = DsqpRequest {
        table: "users".to_string(),
        operation: DsqpOperation::Select,
        filters: vec![("status".to_string(), json!("active"))]
            .into_iter()
            .collect(),
        ..Default::default()
    };

    assert!(router.should_route_to_dsqp(&req));
}

#[tokio::test]
async fn should_route_small_table_to_dsqp() {
    let db = setup().await;
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 小表（count < ROW_THRESHOLD）+ 非索引过滤 → DSQP
    let req = DsqpRequest {
        table: "users".to_string(),
        operation: DsqpOperation::Select,
        filters: vec![("name".to_string(), json!("user1"))]
            .into_iter()
            .collect(),
        ..Default::default()
    };

    assert!(router.should_route_to_dsqp(&req));
}
