use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::index::DirectIndex;

use std::sync::atomic::Ordering;
use std::sync::Arc;

impl super::PksEngine {
    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
        let ns_id = if ns_id > u16::MAX as u64 {
            // A90: 命名空间 ID 接近溢出，回绕到 1 而非 0
            tracing::error!(ns_id, "命名空间 ID 即将溢出 u16 范围，回绕");
            (ns_id % (u16::MAX as u64 - 1) + 1) as u16
        } else {
            ns_id as u16
        };
        // B119: 回绕后检查 ID 碰撞，线性探测下一个可用 ID
        let ns_id = {
            let namespaces = self.namespaces.read();
            if namespaces.contains_key(&ns_id) {
                (1..=u16::MAX)
                    .find(|&c| !namespaces.contains_key(&c))
                    .unwrap_or(ns_id)
            } else {
                ns_id
            }
        };
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[])?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new(ns_id, name.to_string()));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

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

        let ns_id_raw = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
        let ns_id = if ns_id_raw > u16::MAX as u64 {
            // A90: 命名空间 ID 接近溢出，回绕到 1 而非 0
            tracing::error!(ns_id = ns_id_raw, "命名空间 ID 即将溢出 u16 范围，回绕");
            (ns_id_raw % (u16::MAX as u64 - 1) + 1) as u16
        } else {
            ns_id_raw as u16
        };
        // B119: 回绕后检查 ID 碰撞，线性探测下一个可用 ID
        let ns_id = {
            let namespaces = self.namespaces.read();
            if namespaces.contains_key(&ns_id) {
                (1..=u16::MAX)
                    .find(|&c| !namespaces.contains_key(&c))
                    .unwrap_or(ns_id)
            } else {
                ns_id
            }
        };
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields)?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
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
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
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
