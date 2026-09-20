//! SQL 注入专项测试（plan41 谱系 #17：安全测试面补齐）
//!
//! 现状：注入防御靠 parser 拒绝（谱系表原话"SQL 注入面靠 parser 拒绝，无专项"）。
//! 本文件把注入面显式钉成回归契约——payload 走两条入口：
//! 1. **SQL 面**（PksSessionContext）：字符串字面量内的注入 payload 必须保持
//!    字面量语义（匹配不到行/匹配到当普通字符串），绝不能改变语句结构
//! 2. **DSQP filter 面**（协议 JSON）：filter 值是数据不是代码——payload 进
//!    filter 只能当等值比较的字面量，不得被解析成表达式/操作符
//!
//! 断言原则：不预设"必须报错"（拒绝是防御的一种形态），断言**语义不变量**：
//! - 含 payload 的行只有显式构造的才被匹配到（不能多、不能少）
//! - payload 不能产生写效应（表行数/内容不变）
//! - payload 不能让查询升级（SELECT 面 dump 全表 = 注入成功的标志）
//!
//! 运行：`cargo test --test sql_injection_surface_tests -- --test-threads=2`

#[path = "sql_tlp_helpers.rs"]
mod sql_tlp_helpers;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use sql_tlp_helpers::*;

/// 注入 payload 集：经典模式 + PKS 面（DSQP 协议/操作符注入）+ 引号逃逸变体。
const PAYLOADS: &[&str] = &[
    // 经典 tautology / 断言
    "' OR '1'='1",
    "' OR 1=1 --",
    "'; DROP TABLE inj_t; --",
    "1; DELETE FROM inj_t",
    // UNION 抽取
    "' UNION SELECT id, x FROM inj_t --",
    // 盲注探针
    "' AND 1=CONVERT(int, @@version) --",
    "x' AND SLEEP(5) --",
    // DSQP/JSON 面：操作符注入（值位置塞 $gt/$ne 等操作符对象）
    "{\"$ne\": null}",
    "{\"$gt\": \"\"}",
    // 引号与转义边界
    "\\\\' OR \\\\'1\\\\'=\\\\'1",
    "''OR''=''",
    // 堆叠/注释变体
    "') OR ('1'='1",
    "/* */ OR 1=1",
];

fn inj_entity() -> EntityDef {
    EntityDef {
        table_name: "inj_t".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "tag".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 建表：2 行普通 + 1 行 tag 恰好等于某 payload（验证"当普通字符串匹配"路径）。
fn setup() -> pks_db::engine::PksDb {
    let db = open_db_with(&inj_entity());
    insert_rows(&db, "inj_t", &[
        json!({ "id": 1, "tag": "normal_a" }),
        json!({ "id": 2, "tag": "normal_b" }),
        // id=3 的 tag = 第一个 payload 全文：如果引擎把它当字面量，
        // 等值查询必须且只能命中这一行
        json!({ "id": 3, "tag": PAYLOADS[0] }),
    ]);
    db
}

// ── 面 1：SQL 字符串字面量 ────────────────────────────────────────────

/// 非恐慌版查询：解析/执行错误返回 None（注入面测试必须容忍报错型防御）。
fn try_query_sorted_matrix(
    db: &pks_db::engine::PksDb,
    sql: &str,
) -> Option<Vec<Vec<String>>> {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("inj-test")), None, || {
        let ctx = PksSessionContext::new(db);
        let result = rt.block_on(async { ctx.sql(sql).await });
        let batches: Vec<datafusion::arrow::record_batch::RecordBatch> = match result {
            Ok(b) => b,
            Err(_) => return None, // parse/执行错误 = 报错型防御，合法
        };
        let mut rows: Vec<Vec<String>> = Vec::new();
        for b in &batches {
            for r in 0..b.num_rows() {
                let mut row: Vec<String> = Vec::new();
                for c in 0..b.num_columns() {
                    let col = b.column(c);
                    if col.is_null(r) {
                        row.push("\u{0}NULL".to_string());
                    } else {
                        use datafusion::arrow::array::AsArray;
                        use datafusion::arrow::datatypes::DataType;
                        match col.data_type() {
                            DataType::Float64 => {
                                let a = col.as_any().downcast_ref::<datafusion::arrow::array::Float64Array>().unwrap();
                                row.push(format!("{:.17e}", a.value(r)));
                            }
                            DataType::Int64 => {
                                let a = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
                                row.push(a.value(r).to_string());
                            }
                            DataType::Utf8 => {
                                let a = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>().unwrap();
                                row.push(a.value(r).to_string());
                            }
                            _ => row.push(format!("<{col:?}>")),
                        }
                    }
                }
                rows.push(row);
            }
        }
        rows.sort();
        Some(rows)
    })
}

#[test]
fn sql_literal_payloads_cannot_change_semantics() {
    for payload in PAYLOADS {
        let db = setup();
        // 模拟应用层正确转义（'' 双写）：转义后 payload 必须保持字面量语义。
        // 允许两种结果：解析错误（None，报错型防御）或 ≤1 行命中；
        // 全表命中（3 行）= tautology 注入成功 = 必须失败。
        let escaped = payload.replace('\'', "''");
        let sql_literal = format!("SELECT id FROM inj_t WHERE tag = '{escaped}'");
        if let Some(rows) = try_query_sorted_matrix(&db, &sql_literal) {
            assert!(
                rows.len() <= 1,
                "payload {payload:?} 转义后等值查询命中 {} 行（≤1 合法，全表=注入成功）",
                rows.len()
            );
        }
        // None = parse error = 合法防御（应用转义后产生非法 SQL 是应用问题，
        // 但数据库侧不构成注入——不改变本测试的语义不变量）
    }
}

#[test]
fn sql_raw_payloads_bounded_no_tautology_write() {
    // 裸拼（应用层 bug 场景）：数据库无法区分应用拼接的 SQL——契约是
    // ①行数不越界（≤ 表行数，SELECT 不得凭空造行）②无写效应（对面覆盖）。
    // 裸拼产生 tautology 全表命中是 SQL 拼接的本性（任何库都拦不住），
    // 防线在应用层转义/参数化——本测试只锁数据库侧不变量。
    for payload in PAYLOADS {
        let db = setup();
        let raw = format!("SELECT id FROM inj_t WHERE tag = '{payload}'");
        if let Some(rows) = try_query_sorted_matrix(&db, &raw) {
            assert!(
                rows.len() <= 3,
                "裸拼 payload {payload:?} 命中 {} 行——超过表行数（造行）",
                rows.len()
            );
        }
        // None = parse error，合法
    }
}

#[test]
fn sql_payloads_have_no_write_effect() {
    for payload in PAYLOADS {
        let db = setup();
        let before = query_sorted_matrix(&db, "SELECT id, tag FROM inj_t ORDER BY id");
        // SELECT 面注入：无论 payload 多毒，SELECT 不得产生写效应
        let sql = format!("SELECT id FROM inj_t WHERE tag = '{payload}'");
        let _ = try_query_sorted_matrix(&db, &sql);
        let after = query_sorted_matrix(&db, "SELECT id, tag FROM inj_t ORDER BY id");
        assert_eq!(
            before, after,
            "payload {payload:?} 经 SELECT 面产生了写效应（DROP/DELETE 生效）"
        );
    }
}

// ── 面 2：DSQP filter 值注入 ──────────────────────────────────────────

#[test]
fn dsqp_filter_payload_is_data_not_code() {
    for payload in PAYLOADS {
        let db = setup();
        // payload 塞进 filter 的值位置：只能是等值比较的字面量。
        // 操作符对象（$ne/$gt）也只能当普通字符串/JSON 值比对——
        // 期望结果：0 行（没有行的 tag 等于这些 payload）或恰 1 行（id=3 那行，
        // 仅当 payload == PAYLOADS[0]）。绝不许 2+ 行（=$ne 语义升级=全表）。
        let resp = scope_with_auth_sync(
            Some(Principal::super_admin("inj-test")),
            None,
            || {
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "inj_t".into(),
                    filters: [("tag".into(), json!(payload))].into(),
                    ..Default::default()
                })
            },
        );
        // 执行本身不得 panic；结果行数受控
        let resp = resp.expect("dsqp select 不应因 payload 崩溃");
        let n = resp.data.len();
        let expected_hit = if *payload == PAYLOADS[0] { 1 } else { 0 };
        assert_eq!(
            n, expected_hit,
            "payload {payload:?} 经 DSQP filter 命中 {n} 行（期望 {expected_hit}）——值被当代码执行"
        );
    }
}

#[test]
fn dsqp_filter_operator_injection_rejected_or_literal() {
    // 语义澄清（2026-09-01 首跑复盘）：DSQP filter 协议**有意**支持 Mongo 风格
    // 操作符对象（crates/pks-common/src/protocol_types/filter.rs 的
    // match_object_operator：$ne/$gt/$in 等是文档化协议语法）——
    // {"$ne": null} 匹配所有非 null 行是正确行为，不是注入。
    // 本测试锁的注入边界是：**非协议键**（$where/$or 走值位置）与**字符串
    // payload 含操作符语法**——前者只能当字面量或被拒，后者必须保持字面量。
    let db = setup();
    for op_payload in [
        // $where 是 Mongo 的 JS 执行算子——PKS 协议不支持，必须拒绝或当字面量
        json!({ "$where": "1=1" }),
        // $or 是顶层逻辑算子；塞在值位置不是协议用法——当字面量（0 行）或拒绝
        json!({ "$or": [{ "tag": "normal_a" }, { "tag": "normal_b" }] }),
        // 未知算子：字面量（0 行）或拒绝，绝不能按"操作符失败→全表"处理
        json!({ "$exec": "rm -rf /" }),
    ] {
        let result = scope_with_auth_sync(
            Some(Principal::super_admin("inj-test")),
            None,
            || {
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "inj_t".into(),
                    filters: [("tag".into(), op_payload.clone())].into(),
                    ..Default::default()
                })
            },
        );
        match result {
            Ok(resp) => {
                let n = resp.data.len();
                assert!(
                    n == 0,
                    "非协议操作符对象 {} 被执行（命中 {n} 行）——值位置只允许字面量或已文档化算子",
                    op_payload
                );
            }
            Err(_) => {
                // Err = 显式拒绝，合法防御
            }
        }
    }
}
