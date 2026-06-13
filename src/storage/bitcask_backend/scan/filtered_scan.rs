/// 过滤扫描实现
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::scan::deserialize_row_shared_internal;
use crate::storage::bitcask_backend::serialize::raw_field_matches_binary;
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_filtered_impl(&self, table: &str, filters: &[(&str, &Value)]) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let single_filters: HashMap<String, Value> = filters
            .iter()
            .map(|(k, v)| (k.to_string(), (*v).clone()))
            .collect();

        BitcaskBackend::scan_filtered_hashmap_impl(self, table, &single_filters)
    }

    pub(crate) fn scan_filtered_hashmap_impl(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let shared_fn = get_field_names(table);

        let indexed_field = filters.iter().find(|(field, val)| {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                return false;
            }
            if let Some(entity) = entity::get_entity(table) {
                entity.fields.iter().any(|f| f.indexed && f.name == **field)
            } else {
                false
            }
        });

        if let Some((idx_field, idx_val)) = indexed_field {
            let remaining_filters: Vec<(String, CompactValue, FilterOp)> = filters
                .iter()
                .filter(|(field, _val)| {
                    if let Some(entity) = entity::get_entity(table) {
                        !entity.fields.iter().any(|f| f.indexed && f.name == **field)
                    } else {
                        true
                    }
                })
                .map(|(field, val)| {
                    let cv_val = CompactValue::from_json_value(val.clone());
                    let op = parse_filter(field, val);
                    (field.clone(), cv_val, op)
                })
                .collect();

            let entries = self
                .engine
                .query_by_field(table, idx_field, idx_val)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            let mut rows: Vec<Row> = if remaining_filters.is_empty() {
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        deserialize_row_shared_internal(&value_bytes, &shared_fn)
                    })
                    .collect()
            } else {
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters
                            .iter()
                            .all(|(field, cv_val, op)| {
                                raw_field_matches_binary(&value_bytes, field, cv_val, op, &shared_fn)
                            });
                        if passes {
                            deserialize_row_shared_internal(&value_bytes, &shared_fn)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        let binary_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .map(|(field, val)| {
                let cv = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv, op)
            })
            .collect();

        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = binary_filters
                    .iter()
                    .all(|(field, cv_val, op)| raw_field_matches_binary(value_bytes, field, cv_val, op, &shared_fn));
                if passes {
                    if let Some(row) = deserialize_row_shared_internal(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_filtered_binary_impl(&self, table: &str, filters: &[(String, CompactValue)]) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let shared_fn = get_field_names(table);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = filters
                    .iter()
                    .all(|(field, cv_val)| {
                        let op = FilterOp::Eq(cv_val.clone().into());
                        raw_field_matches_binary(value_bytes, field, cv_val, &op, &shared_fn)
                    });
                if passes {
                    if let Some(row) = deserialize_row_shared_internal(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }
}
