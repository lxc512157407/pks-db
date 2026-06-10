/// 工具模块 - 通用辅助函数
///
/// 职责：
/// 1. 过滤条件解析
/// 2. 复合查询检测
/// 3. JOIN 表检测
///
/// 设计原则：
/// - 纯函数：无副作用，输入 → 输出
/// - 可复用：被多个模块调用

use super::DsqpExecutor;
use crate::protocol::DsqpRequest;
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 提取单表过滤条件
    ///
    /// # 参数
    /// - `filters`: 原始过滤条件（可能是多表格式）
    /// - `table`: 目标表名
    ///
    /// # 返回
    /// - 单表格式的过滤条件
    ///
    /// # 示例
    /// ```json
    /// // 输入（多表格式）：
    /// { "users": {"age": {"$gt": 25}}, "$or": [...] }
    /// // 输出（单表格式）：
    /// { "age": {"$gt": 25} }
    /// ```
    pub fn extract_table_filters(
        filters: &HashMap<String, Value>,
        table: &str,
    ) -> HashMap<String, Value> {
        // 1. 多表格式：filters 以表名为 key
        match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // 2. 单表格式：filters 以字段名为 key
                // 只保留非表名、非 $ 操作符的字段
                filters
                    .iter()
                    .filter(|(k, _)| {
                        *k != table
                            && !k.starts_with('$')
                            && crate::entity::get_entity(k).is_none()
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            }
        }
    }

    /// 检测是否包含复合查询条件
    ///
    /// # 参数
    /// - `filters`: 过滤条件
    ///
    /// # 返回
    /// - true: 包含 $or/$and/$not
    /// - false: 不包含
    pub fn has_compound_filters(filters: &HashMap<String, Value>) -> bool {
        filters
            .keys()
            .any(|k| k == "$or" || k == "$and" || k == "$not")
    }

    /// 检测是否需要 JOIN（跨表查询）
    ///
    /// # 参数
    /// - `req`: DSQP 请求
    ///
    /// # 返回
    /// - 需要 JOIN 的表名列表
    pub fn detect_join_tables(req: &DsqpRequest) -> Vec<String> {
        let mut join_tables = Vec::new();

        // 1. 从 filters 中检测非主表
        for key in req.filters.keys() {
            if key != &req.table
                && !key.starts_with('$')
                && crate::entity::get_entity(key).is_some()
            {
                join_tables.push(key.clone());
            }
        }

        // 2. 从 fields 中检测非主表
        for key in req.fields.keys() {
            if key != &req.table && !join_tables.contains(key) {
                join_tables.push(key.clone());
            }
        }

        join_tables
    }
}
