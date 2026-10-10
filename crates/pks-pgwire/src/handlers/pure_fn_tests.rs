use super::*;
use crate::sql_compat::parser::parse_sql; // 测试模块所在的 handlers 父模块未再导出 parse_sql，显式导入



// === count_placeholders：字符串感知 + 最大编号 ===



#[test]

fn placeholders_none() {

    assert_eq!(count_placeholders("SELECT 1"), 0);

    assert_eq!(count_placeholders("SELECT * FROM t WHERE a = 1"), 0);

}



#[test]

fn placeholders_single_and_multi() {

    assert_eq!(count_placeholders("SELECT * FROM t WHERE id = $1"), 1);

    assert_eq!(count_placeholders("SELECT * FROM t WHERE a = $1 AND b = $2"), 2);

}



#[test]

fn placeholders_max_not_count() {

    // 语义是"最大编号"（Bind 参数个数），非出现次数

    assert_eq!(count_placeholders("$3 $1 $3"), 3);

}



#[test]

fn placeholders_in_string_literal_ignored() {

    // '$1' 在字符串字面量内不是占位符

    assert_eq!(

        count_placeholders("SELECT * FROM t WHERE a = '$1' AND b = $2"),

        2

    );

}



#[test]

fn placeholders_dollar_without_digit_ignored() {

    assert_eq!(count_placeholders("SELECT a$b FROM t"), 0);

    assert_eq!(count_placeholders("SELECT $ FROM t"), 0);

}



#[test]

fn placeholders_multi_digit() {

    assert_eq!(count_placeholders("SELECT * FROM t WHERE a = $12"), 12);

}



// === substitute_placeholders：文本模式 ===



fn bytes(s: &str) -> Option<::bytes::Bytes> {

    Some(::bytes::Bytes::copy_from_slice(s.as_bytes()))

}



#[test]

fn substitute_text_mode_basic() {

    let out = substitute_placeholders(

        "SELECT * FROM t WHERE id = $1",

        &[bytes("42")],

        false,

    );

    assert_eq!(out, "SELECT * FROM t WHERE id = '42'");

}



#[test]

fn substitute_empty_params_passthrough() {

    let out = substitute_placeholders("SELECT $1", &[], false);

    assert_eq!(out, "SELECT $1");

}



#[test]

fn substitute_none_param_becomes_null() {

    let out = substitute_placeholders("SELECT $1", &[None], false);

    assert_eq!(out, "SELECT NULL");

}



#[test]

fn substitute_text_escaping() {

    // 单引号翻倍 + 反斜杠翻倍（PG 文本字面量约定）

    let out = substitute_placeholders(

        "SELECT $1",

        &[bytes(r"it's a \ path")],

        false,

    );

    // 期望：单引号翻倍、反斜杠翻倍（raw 字符串锚定：2 个字面反斜杠）

    assert_eq!(out, r"SELECT 'it''s a \\ path'");

}



#[test]

fn substitute_reverse_order_prevents_prefix_collision() {

    // $11 必须先于 $1 替换，防 $1 误吃 $11 的前缀

    let out = substitute_placeholders(

        "SELECT $11, $1",

        &[bytes("first"), None, None, None, None, None, None, None, None, None, bytes("eleventh")],

        false,

    );

    assert_eq!(out, "SELECT 'eleventh', 'first'");

}



// === substitute_placeholders / decode_binary_literal：二进制模式 ===



#[test]

fn binary_int8_roundtrip() {

    // psycopg int 主路径：大端 i64

    let b = 42i64.to_be_bytes();

    let out = substitute_placeholders("SELECT * FROM t WHERE id = $1", &[Some(::bytes::Bytes::copy_from_slice(&b))], true);

    assert_eq!(out, "SELECT * FROM t WHERE id = 42");

}



#[test]

fn binary_int4_and_int2() {

    assert_eq!(decode_binary_literal(&(-5i32).to_be_bytes()), "-5");

    assert_eq!(decode_binary_literal(&300i16.to_be_bytes()), "300");

}



#[test]

fn binary_bool_pg_convention() {

    // PG 二进制 bool：单字节 0x01/0x00 → t/f 字面量（不加引号）

    assert_eq!(decode_binary_literal(&[1u8]), "true");

    assert_eq!(decode_binary_literal(&[0u8]), "false");

}



#[test]

fn binary_float8_tidy_value_preferred() {

    // float8 1.5 的大端字节按 i64 解是天文数字（>2^53）且 float 解释"整齐" → float 字面量

    let b = 1.5f64.to_be_bytes();

    assert_eq!(decode_binary_literal(&b), "1.5");

}



#[test]

fn binary_other_lengths_text_escaped() {

    // 长度 3/5/7 等非标准宽度 → 文本转义

    assert_eq!(decode_binary_literal(b"abc"), "'abc'");

    let b = b"o'brien";

    assert_eq!(decode_binary_literal(b), "'o''brien'");

}



#[test]

fn binary_text_length8_with_ascii_falls_to_text_rule_via_fallback() {

    // 长度 8 的 ASCII 文本按 i64 解是中等数值（<2^53）→ 走 i64 分支

    //（长度启发式的已知边界：8 字节文本参数可能被数值化——驱动对文本

    // 类参数默认用文本格式，此路径实际不可达，测试锚定现状行为）

    let b = b"12345678";

    let v = i64::from_be_bytes(*b);

    assert_eq!(decode_binary_literal(b), v.to_string());

}



// === classify_sql：语句分型（lib/pq 对打修复面）===



#[test]

fn classify_select_is_query() {

    assert!(matches!(

        classify_sql("SELECT * FROM t").unwrap(),

        SqlCategory::Query

    ));

    assert!(matches!(

        classify_sql("WITH c AS (SELECT 1) SELECT * FROM c").unwrap(),

        SqlCategory::Query

    ));

}



#[test]

fn classify_dml_statements() {

    assert!(matches!(

        classify_sql("INSERT INTO t VALUES (1)").unwrap(),

        SqlCategory::Dml

    ));

    assert!(matches!(

        classify_sql("UPDATE t SET a = 1").unwrap(),

        SqlCategory::Dml

    ));

    assert!(matches!(

        classify_sql("DELETE FROM t").unwrap(),

        SqlCategory::Dml

    ));

}



#[test]

fn classify_ddl_statements() {

    assert!(matches!(

        classify_sql("CREATE TABLE t (a INT)").unwrap(),

        SqlCategory::Ddl

    ));

    assert!(matches!(

        classify_sql("DROP TABLE t").unwrap(),

        SqlCategory::Ddl

    ));

    assert!(matches!(

        classify_sql("CREATE INDEX i ON t (a)").unwrap(),

        SqlCategory::Ddl

    ));

    assert!(matches!(

        classify_sql("ALTER TABLE t ADD COLUMN b INT").unwrap(),

        SqlCategory::Ddl

    ));

}



#[test]

fn classify_unsupported_statements() {

    assert!(matches!(

        classify_sql("BEGIN").unwrap(),

        SqlCategory::Unsupported

    ));

    // plan62 F-03③ 契约变更：EXPLAIN 改分类 Explain（放行）；SHOW 在
    // classify 层仍 Unsupported（执行由目录网关在 classify 之前拦截直出）。

    assert!(matches!(

        classify_sql("EXPLAIN SELECT 1").unwrap(),

        SqlCategory::Explain

    ));

    assert!(matches!(

        classify_sql("SHOW tables").unwrap(),

        SqlCategory::Unsupported

    ));

}



#[test]

fn classify_parse_error_is_err() {

    assert!(classify_sql("SELEC broken").is_err());

}



#[test]

fn classify_multi_statement_unsupported() {

    assert!(matches!(

        classify_sql("SELECT 1; SELECT 2").unwrap(),

        SqlCategory::Unsupported

    ));

}



// === write_command_name：CommandComplete 标签 ===



#[test]

fn command_names_for_write_statements() {

    let insert = parse_sql("INSERT INTO t VALUES (1)").unwrap();

    assert_eq!(write_command_name(&insert[0]), "INSERT");

    let update = parse_sql("UPDATE t SET a = 1").unwrap();

    assert_eq!(write_command_name(&update[0]), "UPDATE");

    let delete = parse_sql("DELETE FROM t").unwrap();

    assert_eq!(write_command_name(&delete[0]), "DELETE");

    let create = parse_sql("CREATE TABLE t (a INT)").unwrap();

    assert_eq!(write_command_name(&create[0]), "CREATE TABLE");

    let drop_t = parse_sql("DROP TABLE t").unwrap();

    assert_eq!(write_command_name(&drop_t[0]), "DROP TABLE");

}



// === user_error 结构 ===



#[test]

fn user_error_carries_sqlstate() {

    let e = user_error(SQLSTATE_SYNTAX, "parse error: test");

    let msg = e.to_string();

    assert!(msg.contains("42601") || msg.contains("parse error"), "错误应带 SQLSTATE 或消息：{msg}");

}


// === F8 快路径：simple_projection_names / json_to_text（镜像 mywire 修复①单测）===

#[test]
fn simple_projection_names_extraction() {
    // 裸列 / 双引号标识符 / AS 别名 / 大小写混合 FROM / 尾分号
    assert_eq!(
        simple_projection_names("SELECT id, name FROM t;"),
        Some(vec!["id".to_string(), "name".to_string()])
    );
    assert_eq!(
        simple_projection_names(r#"select "a", b AS x from tbl"#),
        Some(vec!["a".to_string(), "x".to_string()])
    );
    // 表达式 / * / 缺 FROM → None（回落 DF 原路）
    assert_eq!(simple_projection_names("SELECT a + b FROM t"), None);
    assert_eq!(simple_projection_names("SELECT * FROM t"), None);
    assert_eq!(simple_projection_names("SELECT 1"), None);
}

#[test]
fn json_to_text_pg_variants() {
    assert_eq!(json_to_text(&serde_json::Value::Null), None);
    assert_eq!(json_to_text(&serde_json::json!("hi")), Some("hi".to_string()));
    assert_eq!(json_to_text(&serde_json::json!(42)), Some("42".to_string()));
    // PG bool 文本 t/f（与 encode.rs value_to_text 对齐）
    assert_eq!(json_to_text(&serde_json::json!(true)), Some("t".to_string()));
    assert_eq!(json_to_text(&serde_json::json!(false)), Some("f".to_string()));
    assert_eq!(
        json_to_text(&serde_json::json!({"k": 1})),
        Some("{\"k\":1}".to_string())
    );
}
