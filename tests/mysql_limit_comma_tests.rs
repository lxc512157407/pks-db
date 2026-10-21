//! BATCH-114 探针实证后的根修单测：MySQL `LIMIT offset, count` 逗号分页
//! 改写（rewrite_mysql_limit_comma）。
//!
//! 语义（MySQL 口径）：`LIMIT o, c` ≡ `LIMIT c OFFSET o`。改写发生在文本
//! 层（parse 前）——sqlparser 的 GenericDialect 不认逗号形态（静默丢整个
//! limit 子句 → 全表返回，🔴 静默多数据；MySQL 语料 12 处 statement ok
//! 掩盖）。AST 层方案不可行：解析本身失败/丢子句，无从改起。

use pks_db::sql_compat::parser::rewrite_mysql_limit_comma;

#[test]
fn comma_limit_rewrites_to_offset_form() {
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT id FROM t ORDER BY id LIMIT 2, 2"),
        "SELECT id FROM t ORDER BY id LIMIT 2 OFFSET 2"
    );
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT * FROM t LIMIT 0, 20"),
        "SELECT * FROM t LIMIT 20 OFFSET 0"
    );
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT x FROM t LIMIT 8, 1"),
        "SELECT x FROM t LIMIT 1 OFFSET 8"
    );
    // 无空格形态（语料原句 LIMIT 0,20）
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT * FROM t LIMIT 0,20"),
        "SELECT * FROM t LIMIT 20 OFFSET 0"
    );
}

#[test]
fn comma_limit_preserves_unrelated_forms() {
    // 单 LIMIT / LIMIT..OFFSET / 无 LIMIT：零扰动
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT id FROM t ORDER BY id LIMIT 2"),
        "SELECT id FROM t ORDER BY id LIMIT 2"
    );
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT id FROM t LIMIT 2 OFFSET 2"),
        "SELECT id FROM t LIMIT 2 OFFSET 2"
    );
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT id FROM t WHERE a IN (1, 2)"),
        "SELECT id FROM t WHERE a IN (1, 2)"
    );
    // 字符串字面量内的 "LIMIT 1,2" 不改写
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT 'LIMIT 1,2' FROM t"),
        "SELECT 'LIMIT 1,2' FROM t"
    );
    // 子查询里的逗号 LIMIT 同样改写（文本层不区分嵌套层级）
    assert_eq!(
        rewrite_mysql_limit_comma("SELECT * FROM (SELECT a FROM b LIMIT 4, 4) AS s"),
        "SELECT * FROM (SELECT a FROM b LIMIT 4 OFFSET 4) AS s"
    );
}
