//! UPDATE SQL 语义对齐件（plan62 F-03①②）：0 行命中 no-op + 赋值列存在性校验。
//!
//! 引擎契约 vs SQL 语义的边界裁定（plan62 F-03，只动 SQL 消费面）：
//! - 引擎 `execute_update` 对 0 行命中返回 `status=error + NotFound`（OrphanResurrection
//!   契约，executor_core_coverage_supplement_tests.rs:596 锚定）——**不动引擎**；
//! - PG/MySQL/SQLite 对 UPDATE 0 行命中均为 no-op 成功（CommandComplete UPDATE 0），
//!   SQL 消费面（router / plugin / pgwire / mywire）统一经 [`is_no_match_update_response`]
//!   把该响应翻成 success。单点判定防四消费面口径漂移（plan60 双路径教训）。
//! - UPDATE 赋值引用 schema 外列：引擎 `merge_patch_row` 无 schema 校验会静默成功，
//!   对齐 SQLite "no such column" 拒绝语义（[`validate_update_columns`]），校验点在
//!   translator（四消费面共同必经）+ dml_enh 表达式路径。

use pks_common::protocol_types::response_error_code::DsqpErrorCode;
use serde_json::Value;

/// 判定是否"UPDATE 0 行命中"的引擎响应（SQL 语义下应翻转为 no-op 成功）。
///
/// 判据三重锚定（防误吞真错误）：operation=update + status=error +
/// error_code=NotFound。引擎侧唯一产出点 update_main.rs:248（"No records
/// matched the update criteria"）；其他操作（DELETE 0 行本就 success）不进本判定。
pub fn is_no_match_update_response(
    operation: &str,
    status: &str,
    error_code: Option<&DsqpErrorCode>,
) -> bool {
    operation == "update" && status == "error" && matches!(error_code, Some(DsqpErrorCode::NotFound))
}

/// UPDATE 赋值列存在性校验（F-03②）：赋值列不在 schema → Err（对齐 SQLite
/// "no such column" 拒绝语义；引擎 merge_patch_row 无校验会静默成功）。
///
/// 口径：列名大小写不敏感比较（translator `extract_object_name` 对裸标识符
/// 折叠小写，带引号保留——schema 侧同为折叠后名字，逐字段 eq_ignore_ascii_case
/// 兜两侧）；表无 EntityDef（引擎自治表/临时边界）豁免不拦，维持既有行为。
/// `_pks_` 前缀系统列放行（归属/uid 列由内核注入，合法赋值面外但非用户错误）。
pub fn validate_update_columns(
    table: &str,
    data: &serde_json::Map<String, Value>,
    schema_columns: Option<&[String]>,
) -> Result<(), String> {
    let Some(cols) = schema_columns else {
        return Ok(());
    };
    for col in data.keys() {
        if col.starts_with("_pks_") {
            continue;
        }
        if !cols.iter().any(|c| c.eq_ignore_ascii_case(col)) {
            return Err(format!(
                "UPDATE on table '{}': unknown column '{}' in SET clause (no such column)",
                table, col
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_match_judgment_is_triple_anchored() {
        // 三重判据全命中才翻转
        assert!(is_no_match_update_response(
            "update",
            "error",
            Some(&DsqpErrorCode::NotFound)
        ));
        // operation 不符（DELETE 0 行本就 success，不进翻转）
        assert!(!is_no_match_update_response(
            "delete",
            "error",
            Some(&DsqpErrorCode::NotFound)
        ));
        // status 不符（真成功不进）
        assert!(!is_no_match_update_response(
            "update",
            "success",
            Some(&DsqpErrorCode::NotFound)
        ));
        // error_code 不符（NotFound 之外的业务错误不吞）
        assert!(!is_no_match_update_response(
            "update",
            "error",
            Some(&DsqpErrorCode::DuplicateKey)
        ));
        // error_code 缺失（空 filters 全表保护拒绝等）不吞
        assert!(!is_no_match_update_response("update", "error", None));
    }

    #[test]
    fn validate_columns_rejects_unknown_and_allows_known() {
        let schema = vec!["id".into(), "name".into()];
        // 未知列拒绝
        let data = serde_json::Map::from_iter([("nope".to_string(), json!(1))]);
        assert!(validate_update_columns("t", &data, Some(&schema)).is_err());
        // 已知列（大小写不敏感）放行
        let data = serde_json::Map::from_iter([("NAME".to_string(), json!("x"))]);
        assert!(validate_update_columns("t", &data, Some(&schema)).is_ok());
        // 系统列放行
        let data = serde_json::Map::from_iter([("_pks_owner".to_string(), json!("u"))]);
        assert!(validate_update_columns("t", &data, Some(&schema)).is_ok());
        // 无 schema 豁免
        let data = serde_json::Map::from_iter([("anything".to_string(), json!(1))]);
        assert!(validate_update_columns("t", &data, None).is_ok());
        // 错误消息带表名与列名（定位可用）
        let data = serde_json::Map::from_iter([("ghost".to_string(), json!(1))]);
        let err = validate_update_columns("mt", &data, Some(&schema)).unwrap_err();
        assert!(err.contains("'mt'") && err.contains("'ghost'"), "{err}");
    }

    /// F-03② 端到端（plugin 路径）：translator 校验挂在带 schema 的转译入口，
    /// SET 未知列 → "unknown column" 精准消息（先于引擎执行，非引擎静默成功）。
    #[test]
    fn translator_rejects_unknown_update_column_with_precise_message() {
        let stmts = crate::parser::parse_sql("UPDATE mt SET ghost = 1 WHERE id = 1")
            .expect("parse");
        let schema_lookup = |_t: &str| -> Option<Vec<String>> {
            Some(vec!["id".into(), "v".into()])
        };
        let err = crate::translator::translate_statement_to_dsqp_with_schema(
            stmts.into_iter().next().unwrap(),
            &schema_lookup,
        )
        .expect_err("未知列须被 translator 拒绝");
        assert!(
            err.contains("unknown column") && err.contains("'ghost'"),
            "消息须带 unknown column + 列名: {err}"
        );
    }
}
