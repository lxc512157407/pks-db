use super::*;
/// PITR 时间旅行：从 AST 提取 `FOR SYSTEM_TIME AS OF <lsn>` / `VERSION AS OF <lsn>`。
///
/// 遍历 SELECT 的 FROM 主表及 JOIN 表，找到首个带 `TableVersion` 的表，
/// 从其 version 表达式提取 LSN（仅支持数字字面量）。
/// 非数字（如 TIMESTAMP 表达式）返回 None——v2 再做 TIMESTAMP→LSN 映射。
///
/// 这是 DataFusion 原生路径的入口：sqlparser（PksDialect）已把该子句解析进
/// `TableFactor::Table.version`，本函数只做提取，不重造解析轮子。
pub fn extract_pitr_version(stmt: &Statement) -> Option<(String, u64)> {
    let Statement::Query(query) = stmt else {
        return None;
    };
    let SetExpr::Select(select) = &*query.body else {
        return None;
    };
    for twj in &select.from {
        if let Some(hit) = table_factor_pitr(&twj.relation) {
            return Some(hit);
        }
        for join in &twj.joins {
            if let Some(hit) = table_factor_pitr(&join.relation) {
                return Some(hit);
            }
        }
    }
    None
}

/// 从单个 TableFactor 提取 PITR version（table 名 + LSN）。
fn table_factor_pitr(tf: &TableFactor) -> Option<(String, u64)> {
    let TableFactor::Table { name, version, .. } = tf else {
        return None;
    };
    let tv = version.as_ref()?;
    // 仅 LSN 语义：ForSystemTimeAsOf（SQL:2011 标准）/ VersionAsOf（Databricks）。
    // TimestampAsOf / Function / Changes 涉及时间戳/函数映射，v2 再支持。
    let expr = match tv {
        TableVersion::ForSystemTimeAsOf(e) | TableVersion::VersionAsOf(e) => e,
        _ => return None,
    };
    if let Expr::Value(ValueWithSpan {
        value: Value::Number(s, _),
        ..
    }) = expr
    {
        let lsn: u64 = s.parse().ok()?;
        return Some((leaf_name(name), lsn));
    }
    None
}
