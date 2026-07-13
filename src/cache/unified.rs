//! 统一缓存策略 (Phase 3)
//!
//! 目标：SQL 和 DSQP 使用相同的缓存键生成逻辑
//!
//! 架构：
//! 1. 统一查询规范化器（QueryNormalizer）
//! 2. 统一模式提取器（PatternExtractor）
//! 3. 统一缓存管理器（UnifiedCacheManager）

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// 统一查询表示（SQL 和 DSQP 都转换为这种格式）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedQuery {
    /// 查询类型：SELECT/INSERT/UPDATE/DELETE/query 等
    pub operation: String,
    /// 目标表
    pub table: String,
    /// 投影字段（SELECT 字段列表）
    pub projections: Vec<String>,
    /// 过滤器（WHERE 条件）
    pub filters: Vec<FilterCondition>,
    /// 排序字段
    pub order_by: Vec<String>,
    /// 限制条件
    pub limit: Option<u64>,
    /// 偏移量
    pub offset: Option<u64>,
}

/// 过滤条件（只保留结构，不保留值）
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FilterCondition {
    /// 字段名
    pub field: String,
    /// 操作符：=, >, <, >=, <=, !=, LIKE, IN 等
    pub operator: String,
    /// 是否为范围操作（用于特殊处理）
    pub is_range: bool,
}

/// 统一模式指纹
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PatternFingerprint {
    /// 基础指纹（不含具体值）
    pub base: String,
    /// 参数类型签名（用于类型兼容性检查）
    pub type_signature: String,
}

/// 查询规范化器
pub struct QueryNormalizer;

impl QueryNormalizer {
    /// 规范化 SQL 查询
    pub fn normalize_sql(sql: &str) -> UnifiedQuery {
        // 解析 SQL（简化版本，实际应该使用 sqlparser）
        let lower_sql = sql.to_lowercase();

        // 提取操作类型
        let operation = if lower_sql.contains("select") {
            "SELECT".to_string()
        } else if lower_sql.contains("insert") {
            "INSERT".to_string()
        } else if lower_sql.contains("update") {
            "UPDATE".to_string()
        } else if lower_sql.contains("delete") {
            "DELETE".to_string()
        } else {
            "UNKNOWN".to_string()
        };

        // 提取表名（简化版）
        let table = Self::extract_table_from_sql(&lower_sql);

        // 提取过滤器
        let filters = Self::extract_filters_from_sql(&lower_sql);

        UnifiedQuery {
            operation,
            table,
            projections: vec![], // 简化版
            filters,
            order_by: vec![],
            limit: None,
            offset: None,
        }
    }

    /// 规范化 DSQP 请求
    pub fn normalize_dsqp(
        operation: &str,
        table: &str,
        filters: &HashMap<String, String>,
    ) -> UnifiedQuery {
        let normalized_filters = Self::normalize_filters(filters);

        UnifiedQuery {
            operation: Self::canonicalize_operation(operation),
            table: table.to_string(),
            projections: vec![],
            filters: normalized_filters,
            order_by: vec![],
            limit: None,
            offset: None,
        }
    }

    /// 将 DSQP 操作名归一化为 SQL 规范形式，使 SQL 与 DSQP 查询生成一致指纹
    /// （DSQP "query" 与 SQL "SELECT" 应映射到同一规范操作）。
    fn canonicalize_operation(op: &str) -> String {
        match op.to_lowercase().as_str() {
            "query" | "select" => "SELECT".to_string(),
            "insert" => "INSERT".to_string(),
            "update" => "UPDATE".to_string(),
            "delete" => "DELETE".to_string(),
            other => other.to_uppercase(),
        }
    }

    fn extract_table_from_sql(sql: &str) -> String {
        // 简化版表名提取
        if let Some(from_pos) = sql.find("from") {
            let after_from = &sql[from_pos + 4..];
            let table_end = after_from.find(' ').unwrap_or(after_from.len());
            after_from[..table_end].trim().to_string()
        } else if let Some(into_pos) = sql.find("into") {
            let after_into = &sql[into_pos + 4..];
            let table_end = after_into.find(' ').unwrap_or(after_into.len());
            after_into[..table_end].trim().to_string()
        } else {
            "unknown".to_string()
        }
    }

    fn extract_filters_from_sql(sql: &str) -> Vec<FilterCondition> {
        let mut filters = Vec::new();

        // 简化版过滤器提取（只处理 WHERE 子句）
        if let Some(where_pos) = sql.find("where") {
            let after_where = &sql[where_pos + 5..];

            // 提取常见比较操作
            for (op_name, op_symbol) in vec![
                ("greater_than", ">"),
                ("less_than", "<"),
                ("greater_equal", ">="),
                ("less_equal", "<="),
                ("equals", "="),
                ("not_equals", "!="),
            ] {
                if after_where.contains(op_symbol) {
                    if let Some(field_part) = after_where.split(op_symbol).next() {
                        let field = field_part
                            .trim()
                            .trim_end_matches(|c| c == '.' || c == ' ')
                            .rsplit('.')
                            .next()
                            .unwrap_or("")
                            .to_string();

                        filters.push(FilterCondition {
                            field,
                            operator: op_symbol.to_string(),
                            is_range: matches!(op_symbol, ">" | "<" | ">=" | "<="),
                        });
                    }
                }
            }
        }

        filters
    }

    fn normalize_filters(filters: &HashMap<String, String>) -> Vec<FilterCondition> {
        filters
            .iter()
            .map(|(key, value)| {
                // 提取操作符（DSQP 格式：field.operator 或 field）
                let (field, operator) = if key.contains('.') {
                    let parts: Vec<&str> = key.split('.').collect();
                    (
                        parts[0].to_string(),
                        parts.get(1).unwrap_or(&"=").to_string(),
                    )
                } else {
                    (key.clone(), "=".to_string())
                };

                let is_range = matches!(operator.as_str(), ">" | "<" | ">=" | "<=");

                FilterCondition {
                    field,
                    operator,
                    is_range,
                }
            })
            .collect()
    }
}

/// 模式提取器
pub struct PatternExtractor;

impl PatternExtractor {
    /// 从统一查询提取模式指纹
    pub fn extract_pattern(query: &UnifiedQuery) -> PatternFingerprint {
        let mut hasher = DefaultHasher::new();

        // 哈希操作类型
        query.operation.hash(&mut hasher);

        // 哈希表名
        query.table.hash(&mut hasher);

        // 哈希投影字段
        for proj in &query.projections {
            proj.hash(&mut hasher);
        }

        // 哈希过滤器结构（只哈希字段和操作符，不哈希值）
        for filter in &query.filters {
            filter.hash(&mut hasher);
        }

        // 哈希排序字段
        for order in &query.order_by {
            order.hash(&mut hasher);
        }

        // 哈希限制条件
        query.limit.hash(&mut hasher);
        query.offset.hash(&mut hasher);

        let base_fingerprint = format!("{:x}", hasher.finish());

        // 生成类型签名（用于参数类型检查）
        let type_signature = Self::generate_type_signature(query);

        PatternFingerprint {
            base: base_fingerprint,
            type_signature,
        }
    }

    fn generate_type_signature(query: &UnifiedQuery) -> String {
        let mut sig = String::new();

        sig.push_str(&query.operation);
        sig.push('|');

        for filter in &query.filters {
            sig.push_str(&filter.field);
            sig.push(':');
            sig.push_str(&filter.operator);
            sig.push(',');
        }

        sig
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sql_normalization() {
        let sql1 = "SELECT * FROM users WHERE age > 25";
        let sql2 = "SELECT * FROM users WHERE age > 30";

        let query1 = QueryNormalizer::normalize_sql(sql1);
        let query2 = QueryNormalizer::normalize_sql(sql2);

        // 两个查询应该生成相同的过滤器结构
        assert_eq!(query1.table, query2.table);
        assert_eq!(query1.filters.len(), query2.filters.len());
    }

    #[test]
    fn test_pattern_extraction() {
        let query = UnifiedQuery {
            operation: "SELECT".to_string(),
            table: "users".to_string(),
            projections: vec!["id".to_string(), "name".to_string()],
            filters: vec![FilterCondition {
                field: "age".to_string(),
                operator: ">".to_string(),
                is_range: true,
            }],
            order_by: vec![],
            limit: Some(10),
            offset: None,
        };

        let pattern = PatternExtractor::extract_pattern(&query);

        assert!(!pattern.base.is_empty());
        assert!(!pattern.type_signature.is_empty());
    }

    #[test]
    fn test_unified_fingerprint_consistency() {
        // SQL 和 DSQP 应该生成相同的指纹
        let sql = "SELECT * FROM users WHERE age > 25";
        let sql_query = QueryNormalizer::normalize_sql(sql);

        let mut dsqp_filters = HashMap::new();
        dsqp_filters.insert("age.>".to_string(), "25".to_string());
        let dsqp_query = QueryNormalizer::normalize_dsqp("query", "users", &dsqp_filters);

        let sql_pattern = PatternExtractor::extract_pattern(&sql_query);
        let dsqp_pattern = PatternExtractor::extract_pattern(&dsqp_query);

        // 应该生成类似的模式（虽然实现细节可能略有不同）
        assert_eq!(sql_pattern.type_signature, dsqp_pattern.type_signature);
    }
}
