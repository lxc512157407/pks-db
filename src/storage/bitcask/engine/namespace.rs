use crate::storage::bitcask::field_index::FieldIndexManager;
use crate::storage::bitcask::index::{DirectIndex, Index};
use parking_lot::RwLock;
use std::collections::HashSet;
use std::sync::atomic::AtomicU64;

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct NamespaceRuntime {
    pub(crate) id: u16,
    pub(crate) name: String,
    pub(crate) index: Index,
    pub(crate) live_keys: RwLock<HashSet<Vec<u8>>>,
    pub(crate) record_count: AtomicU64,
    pub(crate) field_indexes: RwLock<FieldIndexManager>,
    pub(crate) indexed_fields: Vec<String>,
    pub(crate) direct_index: RwLock<Option<DirectIndex>>,
}

impl NamespaceRuntime {
    pub(crate) fn new(id: u16, name: String) -> Self {
        Self {
            id,
            name,
            index: Index::new(),
            live_keys: RwLock::new(HashSet::new()),
            record_count: AtomicU64::new(0),
            field_indexes: RwLock::new(FieldIndexManager::new(&[])),
            indexed_fields: Vec::new(),
            direct_index: RwLock::new(None),
        }
    }

    pub(crate) fn new_with_indexed_fields(
        id: u16,
        name: String,
        indexed_fields: &[String],
    ) -> Self {
        Self {
            id,
            name,
            index: Index::new(),
            live_keys: RwLock::new(HashSet::new()),
            record_count: AtomicU64::new(0),
            field_indexes: RwLock::new(FieldIndexManager::new(indexed_fields)),
            indexed_fields: indexed_fields.to_vec(),
            direct_index: RwLock::new(None),
        }
    }
}
