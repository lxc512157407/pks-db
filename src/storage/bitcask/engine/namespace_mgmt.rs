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

        // --- BATCH11-🔴-7 审计备注（ID 耗尽回绕未检测） ---
        // 当前实现已检测 ID 耗尽：当 candidate 已被占用时，执行线性扫描
        // `(1..=u16::MAX).find(|&id| !namespaces.contains_key(&id))`；
        // 若全被占用，find 返回 None，`ok_or(EngineError::NamespaceIdExhausted)` 向上传递错误。
        // 回绕本身（raw % (u16::MAX - 1) + 1）不保证唯一性，但后续 contains_key 检查会拦截冲突。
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
        // BATCH11-🔴-6 修复（TOCTOU 竞态条件）：使用写锁保护整个检查-插入操作，
        // 消除"读锁检查后释放，写锁插入前"的竞态窗口。
        // 原实现：
        //   let names = self.namespace_names.read();
        //   if names.contains_key(name) { return Err(...); }
        //   // 竞态窗口：另一线程在此插入同名 namespace
        //   self.namespaces.write().insert(ns_id, rt);
        //   self.namespace_names.write().insert(name, ns_id);
        // 修复后与 create_namespace 一致：单次写锁覆盖检查+插入。
        let ns_id = self.allocate_namespace_id()?;
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields)?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
            self.index_shard_count(),
        ));

        let mut names = self.namespace_names.write();
        if names.contains_key(name) {
            return Err(EngineError::NamespaceExists(name.to_string()));
        }

        self.namespaces.write().insert(ns_id, rt);
        names.insert(name.to_string(), ns_id);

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
