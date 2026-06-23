use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::index::DirectIndex;

use std::sync::atomic::Ordering;
use std::sync::Arc;

impl super::PksEngine {
    /// B63: 提取公共 namespace ID 分配逻辑（消除 create_namespace 与
    /// create_namespace_with_index 之间的 25 行逐字重复）
    fn allocate_namespace_id(&self) -> u16 {
        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
        let ns_id = if ns_id > u16::MAX as u64 {
            // A90: 命名空间 ID 接近溢出，回绕到 1 而非 0
            tracing::error!(ns_id, "命名空间 ID 即将溢出 u16 范围，回绕");
            (ns_id % (u16::MAX as u64 - 1) + 1) as u16
        } else {
            ns_id as u16
        };
        // B119: 回绕后检查 ID 碰撞，线性探测下一个可用 ID
        let namespaces = self.namespaces.read();
        if namespaces.contains_key(&ns_id) {
            (1..=u16::MAX)
                .find(|&c| !namespaces.contains_key(&c))
                .unwrap_or(ns_id)
        } else {
            ns_id
        }
    }

    /// 创建一个不带二级索引的命名空间。
    ///
    /// 分配一个新的 namespace ID（u16，溢出后回绕到 1 并做碰撞检测），
    /// 将 Namespace 记录 append 到 Region 日志，并在内存中注册 runtime。
    ///
    /// - `name`：命名空间名称，需全局唯一
    ///
    /// # 错误
    ///
    /// - `NamespaceExists`：同名命名空间已存在
    /// - 底层 Region append 失败时透传对应错误
    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        // B63: 调用公共 ID 分配方法
        let ns_id = self.allocate_namespace_id();
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[])?;
        self.regions.append(&payload)?;

        let rt = Arc::new(NamespaceRuntime::new(ns_id, name.to_string()));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    /// 创建一个带指定二级索引字段的命名空间。
    ///
    /// 与 [`create_namespace`](Self::create_namespace) 的差异：创建时会声明
    /// `indexed_fields`，后续写入会自动维护这些字段的倒排索引，支持
    /// [`query_by_field`](Self::query_by_field) 等字段查询。
    ///
    /// - `name`：命名空间名称，需全局唯一
    /// - `indexed_fields`：需要建立二级索引的字段名列表
    ///
    /// # 错误
    ///
    /// - `NamespaceExists`：同名命名空间已存在
    /// - 底层 Region append 失败时透传对应错误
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

        // B63: 调用公共 ID 分配方法
        let ns_id = self.allocate_namespace_id();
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

    /// 根据命名空间名称查询其内部 ID。
    ///
    /// - `name`：命名空间名称
    ///
    /// # 返回
    ///
    /// 命名空间存在时返回其 `u16` ID；不存在时返回 `NamespaceNotFound`。
    pub fn namespace_id(&self, name: &str) -> EngineResult<u16> {
        self.namespace_names
            .read()
            .get(name)
            .copied()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    /// 根据命名空间 ID 查询其名称。
    ///
    /// - `ns_id`：命名空间 ID
    ///
    /// # 返回
    ///
    /// 命名空间存在时返回其名称字符串；不存在时返回 `NamespaceNotFound`。
    pub fn namespace_name(&self, ns_id: u16) -> EngineResult<String> {
        self.namespaces
            .read()
            .get(&ns_id)
            .map(|rt| rt.name.clone())
            .ok_or_else(|| EngineError::NamespaceNotFound(format!("id={}", ns_id)))
    }

    /// 列出当前引擎中所有命名空间的名称。
    ///
    /// # 返回
    ///
    /// 返回所有已注册命名空间名称的 `Vec<String>`，顺序由内部 HashMap 决定，
    /// 不做排序保证。无命名空间时返回空 Vec。
    pub fn namespace_names(&self) -> Vec<String> {
        self.namespace_names.read().keys().cloned().collect()
    }

    /// 为命名空间启用 DirectIndex（i64 主键直查索引）。
    ///
    /// DirectIndex 为 8 字节 i64 主键提供 O(1) 点查路径，优于通用 hash index。
    /// 本函数遍历命名空间现有 live keys，将符合 8 字节长度的 key 注入 DirectIndex。
    ///
    /// - `ns_name`：命名空间名称
    /// - `capacity`：DirectIndex 初始容量（槽位数）
    ///
    /// # 错误
    ///
    /// 命名空间不存在时返回 `NamespaceNotFound`。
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
