/// Bitcask 后端打开和初始化模块
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::field_index::FieldIndex;
use crate::storage::pks_backend::Row;
use crate::storage::binary_codec::ZoneMap;
use parking_lot::RwLock as PLRwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

/// BitcaskBackend 存储后端
#[allow(dead_code)]
pub struct BitcaskBackend {
    pub(crate) engine: PksEngine,
    pub(crate) transactions: RwLock<HashMap<String, crate::storage::pks_backend::Transaction>>,
    #[allow(dead_code)]
    pub(crate) indexes: RwLock<HashMap<String, FieldIndex>>,
    pub(crate) record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
    pub(crate) block_indexes: RwLock<HashMap<String, ZoneMap>>,
}

impl BitcaskBackend {
    pub fn open_memory() -> PksResult<Self> {
        let engine = PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: RwLock::new(HashMap::new()),
        })
    }

    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine = PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: RwLock::new(HashMap::new()),
        })
    }

    pub(crate) fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            let indexed: Vec<String> = entity::get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                self.engine
                    .create_namespace(table)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            } else {
                self.engine
                    .create_namespace_with_index(table, &indexed)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            }

            if let Some(ent) = entity::get_entity(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536;
                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
            }
        }
        Ok(())
    }
}