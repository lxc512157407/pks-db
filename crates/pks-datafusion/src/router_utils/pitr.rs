use super::*;
/// PITR 时间旅行：从 AST 提取 AS OF 时点。
///
/// 遍历 SELECT 的 FROM 主表及 JOIN 表，找到首个带 `TableVersion` 的表。
///
/// plan64 双语法（两轴并存，裸数字零行为变更）：
/// - `FOR SYSTEM_TIME AS OF <n>` / `VERSION AS OF <n>`（裸数字）→ **LSN 轴**
///   （WAL 回放，原语义）；
/// - `TIMESTAMP AS OF <n>`（sqlparser 原生 `TableVersion::TimestampAsOf`，
///   Databricks 语法）→ **commit_ts 轴**（文件快照代际，值 = SNAPSHOT TABLE
///   返回的水位）。仅数字字面量；函数/时间戳字符串不支持（v2 再议映射）。
///
/// 这是 DataFusion 原生路径的入口：sqlparser（PksDialect）已把该子句解析进
/// `TableFactor::Table.version`，本函数只做提取，不重造解析轮子。
pub fn extract_pitr_version(stmt: &Statement) -> Option<(String, u64, bool)> {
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

/// 从单个 TableFactor 提取 PITR version（表名 + 时点值 + 是否 commit_ts 轴）。
fn table_factor_pitr(tf: &TableFactor) -> Option<(String, u64, bool)> {
    let TableFactor::Table { name, version, .. } = tf else {
        return None;
    };
    let tv = version.as_ref()?;
    let (expr, commit_ts_axis) = match tv {
        TableVersion::ForSystemTimeAsOf(e) | TableVersion::VersionAsOf(e) => (e, false),
        // plan64：TIMESTAMP AS OF（Databricks 语法，sqlparser 原生变体）=
        // commit_ts 轴（文件快照代际水位）
        TableVersion::TimestampAsOf(e) => (e, true),
        // Function / Changes 涉及函数求值/区间，不支持
        _ => return None,
    };
    if let Expr::Value(ValueWithSpan {
        value: Value::Number(s, _),
        ..
    }) = expr
    {
        let v: u64 = s.parse().ok()?;
        return Some((leaf_name(name), v, commit_ts_axis));
    }
    None
}
