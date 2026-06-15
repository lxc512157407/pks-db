//! 列存管理器 (Columnar Manager)
//!
//! 管理多个列存表的创建、查询和列举。

use std::collections::HashMap;

use super::table::{ColumnarSchema, ColumnarTable};

/// 列存管理器
pub struct ColumnarManager {
    tables: HashMap<String, ColumnarTable>,
}

impl Default for ColumnarManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ColumnarManager {
    pub fn new() -> Self {
        ColumnarManager {
            tables: HashMap::new(),
        }
    }

    pub fn create_table(&mut self, schema: ColumnarSchema) -> &mut ColumnarTable {
        let name = schema.table_name.clone();
        self.tables
            .entry(name.clone())
            .or_insert_with(|| ColumnarTable::new(schema))
    }

    pub fn get_table(&self, name: &str) -> Option<&ColumnarTable> {
        self.tables.get(name)
    }

    pub fn get_table_mut(&mut self, name: &str) -> Option<&mut ColumnarTable> {
        self.tables.get_mut(name)
    }

    pub fn list_tables(&self) -> Vec<&str> {
        self.tables.keys().map(|s| s.as_str()).collect()
    }
}
