use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::index::DirectIndex;

use std::sync::Arc;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    fn allocate_namespace_id(&self) -> EngineResult<u16> {
        let raw = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
        let candidate = if raw > u16::MAX as u64 {
            tracing::error!(ns_id = raw, "命名空间 ID 即将溢出 u16 范围，回绕");
            (raw % (u16::MAX as u64 - 1) + 1) as u16
        } else {
            raw as u16
        };

        let namespaces = self.namespaces.read();
        if !namespaces.contains_key(&candidate) {
            return Ok(candidate);
        }

        (1..=u16::MAX)
            .find(|&id| !namespaces.contains_key(&id))
            .ok_or(EngineError::NamespaceIdExhausted)
    }

    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        let ns_id = self.allocate_namespace_id()?;
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[])?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new(
            ns_id,
            name.to_string(),
            self.index_shard_count(),
        ));

        // 修复并发竞态：使用写锁保护整个检查-插入操作
        let mut names = self.namespace_names.write();
        if names.contains_key(name) {
            return Err(EngineError::NamespaceExists(name.to_string()));
        }

        self.namespaces.write().insert(ns_id, rt);
        names.insert(name.to_string(), ns_id);

        Ok(())
    }

    pub fn create_namespace_with_index(
        &self,
        name: &str,
        indexed_fields: &[String],
    ) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        let ns_id = self.allocate_namespace_id()?;
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields)?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
            self.index_shard_count(),
        ));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    pub fn namespace_id(&self, name: &str) -> EngineResult<u16> {
        self.namespace_names
            .read()
            .get(name)
            .copied()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    pub fn namespace_name(&self, ns_id: u16) -> EngineResult<String> {
        self.namespaces
            .read()
            .get(&ns_id)
            .map(|rt| rt.name.clone())
            .ok_or_else(|| EngineError::NamespaceNotFound(format!("id={}", ns_id)))
    }

    pub fn namespace_names(&self) -> Vec<String> {
        self.namespace_names.read().keys().cloned().collect()
    }

    pub fn enable_direct_index(&self, ns_name: &str, capacity: usize) -> EngineResult<()> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di = DirectIndex::with_capacity(capacity);
        let keys: Vec<Vec<u8>> = ns.live_keys.collect_all();
        for key_bytes in &keys {
            if key_bytes.len() == 8 {
                let k = i64::from_le_bytes(key_bytes.as_slice().try_into().unwrap());
                if let Some(offset) = ns.index.get(key_bytes) {
                    di.set(k, offset);
                }
            }
        }
        *ns.direct_index.write() = Some(di);
        Ok(())
    }

    #[inline]
    pub(crate) fn get_ns_runtime_arc(&self, name: &str) -> Option<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_names.read().get(name).copied()?;
        self.namespaces.read().get(&ns_id).cloned()
    }

    #[inline]
    pub(crate) fn get_ns_runtime(&self, name: &str) -> EngineResult<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_id(name)?;
        self.namespaces
            .read()
            .get(&ns_id)
            .cloned()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }
}
