//! 复合查询模块 - 负责处理 $or, $and, $not 复合查询条件
//!
//! 职责：
//! 1. 解析复合查询条件，分离单表过滤和复合条件
//! 2. 检测是否涉及多表 JOIN
//! 3. 单表：直接在 Row 上做集合运算（retain/extend）
//! 4. 多表：先执行 JOIN，再在 JOIN 结果上应用复合过滤
//!
//! 设计思想：
//! - OR: 并集 (∪)
//! - AND: 交集 (∩)
//! - NOT: 补集 (¬)

mod helpers;
mod join;
mod single_table;

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::protocol::DsqpResponse;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 执行复合查询入口（$or/$and/$not）
    pub fn execute_compound_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 分离单表过滤和复合条件
        let mut table_filters: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut compound_or: Option<&Value> = None;
        let mut compound_and: Option<&Value> = None;
        let mut compound_not: Option<&Value> = None;
        let mut compound_nor: Option<&Value> = None;

        for (key, val) in &req.filters {
            match key.as_str() {
                "$or" => compound_or = Some(val),
                "$and" => compound_and = Some(val),
                "$not" => compound_not = Some(val),
                "$nor" => compound_nor = Some(val),
                _ => {
                    if let Value::Object(map) = val {
                        let filters: HashMap<String, Value> =
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        table_filters.insert(key.clone(), filters);
                    }
                }
            }
        }

        // 2. 收集所有涉及的表
        let mut all_tables: HashSet<String> = std::iter::once(req.table.clone()).collect();
        for t in table_filters.keys() {
            all_tables.insert(t.clone());
        }
        for t in req.fields.keys() {
            all_tables.insert(t.clone());
        }

        // 3. 检测是否需要 JOIN
        let join_tables: Vec<String> = all_tables
            .iter()
            .filter(|t| *t != &req.table)
            .cloned()
            .collect();

        if !join_tables.is_empty() {
            return self.execute_compound_query_with_join(
                req,
                &table_filters,
                &join::CompoundFilters {
                    or: compound_or,
                    and: compound_and,
                    not: compound_not,
                    nor: compound_nor,
                },
                &join_tables,
            );
        }

        // 4. 单表复合查询
        self.execute_compound_query_single_table(
            req,
            &table_filters,
            compound_or,
            compound_and,
            compound_not,
            compound_nor,
        )
    }
}
