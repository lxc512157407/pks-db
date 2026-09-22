use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::index::DirectIndex;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    fn allocate_namespace_id(&self) -> EngineResult<u16> {
        let raw = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
        let candidate = if raw > u16::MAX as u64 {
            tracing::error!(ns_id = raw, "namespace ID about to overflow u16 range, wrapping around");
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

        let rt = Arc::new(NamespaceRuntime::new(
            ns_id,
            name.to_string(),
            self.index_shard_count(),
        ));

        // 🔴-18.30 修复：写锁内做 check-then-append——原子化防止竞态产生重复 Namespace frame。
        // 原顺序（先 append 后取写锁）：两线程各自 append 不同 ns_id 的同名 Namespace frame，
        // 第二个报 NamespaceExists 但 frame 已在日志中→恢复时同名两个 runtime 共存。
        {
            let mut names = self.namespace_names.write();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }

            let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[])?;
            self.regions.append(&payload)?;

            self.namespaces.write().insert(ns_id, rt);
            names.insert(name.to_string(), ns_id);
        }
        // plan47 W3：写锁外刷新（refresh 内部要取 names 读锁——同线程
        // RwLock 重入会死锁，a20_copy_move 卡死实锤）
        self.refresh_ns_lookup_cache();

        Ok(())
    }

    pub fn create_namespace_with_index(
        &self,
        name: &str,
        indexed_fields: &[String],
    ) -> EngineResult<()> {
        // BATCH11-🔴-6 + 🔴-18.30 修复（TOCTOU + WAL ordering 竞态）：
        // 写锁内做 check-then-append——原子化防止竞态产生重复 Namespace frame。
        // 原实现先 append 后取写锁：两线程各自 append 不同 ns_id 同名 frame，
        // 第二个报 NamespaceExists 但 frame 已在日志中→恢复时同名两个 runtime 共存。
        let ns_id = self.allocate_namespace_id()?;

        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
            self.index_shard_count(),
        ));

        {
            let mut names = self.namespace_names.write();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }

            let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields)?;
            self.regions.append(&payload)?;

            self.namespaces.write().insert(ns_id, rt);
            names.insert(name.to_string(), ns_id);
        }
        // plan47 W3：写锁外刷新（避免 RwLock 重入死锁）
        self.refresh_ns_lookup_cache();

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
                let kb = key_bytes.as_slice();
                let k = i64::from_le_bytes([kb[0], kb[1], kb[2], kb[3], kb[4], kb[5], kb[6], kb[7]]);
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
        // plan47 W3：无锁读缓存优先（点查热路径免双 RwLock 读锁）
        if let Some(rt) = self.ns_lookup_cache.load().get(name).cloned() {
            return Some(rt);
        }
        let ns_id = self.namespace_names.read().get(name).copied()?;
        self.namespaces.read().get(&ns_id).cloned()
    }

    #[inline]
    pub(crate) fn get_ns_runtime(&self, name: &str) -> EngineResult<Arc<NamespaceRuntime>> {
        // plan47 W3：缓存命中路径零锁（每 op 省两次 RwLock 读 + 一次 String hash）
        if let Some(rt) = self.ns_lookup_cache.load().get(name).cloned() {
            return Ok(rt);
        }
        self.get_ns_runtime_slow(name)
    }

    /// 权威解析（缓存 miss 时走）：双 RwLock 读 + 回填缓存
    fn get_ns_runtime_slow(&self, name: &str) -> EngineResult<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_id(name)?;
        let rt = self
            .namespaces
            .read()
            .get(&ns_id)
            .cloned()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))?;
        self.ns_lookup_cache.rcu(|cache| {
            let mut next: HashMap<String, Arc<NamespaceRuntime>> =
                HashMap::with_capacity(cache.len() + 1);
            next.extend(cache.iter().map(|(k, v)| (k.clone(), v.clone())));
            next.insert(name.to_string(), Arc::clone(&rt));
            next
        });
        Ok(rt)
    }

    /// 名字表写路径（create/rename/open 恢复）后调：全量刷新读缓存。
    /// 低频操作（建库/改名/启动）——快照成本可忽略。
    pub(crate) fn refresh_ns_lookup_cache(&self) {
        let names = self.namespace_names.read();
        let nss = self.namespaces.read();
        let snap: HashMap<String, Arc<NamespaceRuntime>> = names
            .iter()
            .filter_map(|(name, &id)| nss.get(&id).map(|rt| (name.clone(), Arc::clone(rt))))
            .collect();
        drop(names);
        drop(nss);
        self.ns_lookup_cache.store(Arc::new(snap));
    }

    /// namespace 改名（Plan52 RENAME TABLE）。
    ///
    /// ns_id 与全部数据不动，仅改 name→ns_id 映射并追加新 Namespace frame
    /// 持久化。runtime.name 保留旧名（Arc 共享不可变）——compact 路径的
    /// re-insert 已改为按 namespace_names 反查当前名，不再依赖 runtime.name。
    /// 恢复侧 open.rs 遇同 ns_id 的后续 frame 时先清旧名映射再插入新名，
    /// 保证 reopen 后只有新名有效。
    pub fn rename_namespace(&self, old: &str, new: &str) -> EngineResult<()> {
        let ns_id = self.namespace_id(old)?;
        if old != new && self.namespace_names.read().contains_key(new) {
            return Err(EngineError::NamespaceExists(new.to_string()));
        }

        // 追加新 frame：恢复时按 ns_id 建立新名映射（旧 frame 的旧名
        // 映射由恢复侧的同 ns_id 去重逻辑清除）。
        let indexed_fields = self
            .namespaces
            .read()
            .get(&ns_id)
            .map(|rt| rt.indexed_fields.clone())
            .unwrap_or_default();
        let payload = format::encode_namespace_payload(ns_id, new.as_bytes(), &indexed_fields)?;
        self.regions.append(&payload)?;

        // 内存映射原子切换：单一写锁内 remove(old)+insert(new)，
        // 与并发 namespace_id(old) 查询互斥。
        {
            let mut names = self.namespace_names.write();
            names.remove(old);
            names.insert(new.to_string(), ns_id);
        }
        // plan47 W3：写锁外刷新（避免 RwLock 重入死锁）
        self.refresh_ns_lookup_cache();
        Ok(())
    }

    /// ns_id → 当前有效名（compact re-insert 用）。
    /// 遍历 namespace_names 反查而非读 runtime.name：rename 后
    /// runtime.name 是旧名，namespace_names 才是权威映射。
    pub fn namespace_current_name(&self, ns_id: u16) -> Option<String> {
        let names = self.namespace_names.read();
        names
            .iter()
            .find(|(_, id)| **id == ns_id)
            .map(|(name, _)| name.clone())
    }
}
