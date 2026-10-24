use super::*;
impl<'a> StructureIo<'a> {
    /// key 是否在任意结构（主键 + 4 类 TAG_*）存在
    pub fn key_any_exists(&self, key: &[u8]) -> bool {
        if self.engine.get(self.ns, key).ok().flatten().is_some() {
            return true;
        }
        self.exists(TAG_HASH, key)
            || self.exists(TAG_LIST, key)
            || self.exists(TAG_SET, key)
            || self.exists(TAG_ZSET, key)
    }

    /// 删除 user key 全部分量（主键 + 4 类 TAG_* + TTL 键），用于 RENAME
    /// 前清空目标旧值 / DEL 级联。分片感知：结构键先清尾部分片再删头。
    pub fn delete_user_key(&self, key: &[u8]) {
        let _ = self.engine.remove(self.ns, key);
        // plan47 W3：member key + 计数器也在清除面内（Hash/ZSet 混合存储）
        let h_fields: Vec<Vec<u8>> = self.hash_load(key).iter().map(|(f, _)| f.clone()).collect();
        let z_members: Vec<Vec<u8>> = self.zset_load(key).iter().map(|(_, m)| m.clone()).collect();
        for tag in [TAG_HASH, TAG_LIST, TAG_SET, TAG_ZSET, TAG_TTL, TAG_STREAM, TAG_SGROUP] {
            let _ = self.shard_remove(tag, key);
        }
        self.purge_user_key(TAG_HASH, key, &h_fields);
        self.purge_user_key(TAG_ZSET, key, &z_members);
        // plan56 P0：树随键失效（生命周期纪律）
        zset_tree_invalidate(self.engine, self.ns, key);
    }

    /// 把 src user key 的全部分量迁到 dst（src 需存在；dst 旧值被覆盖）。
    /// RENAME/RENAMENX 用。先读再写再删 src。结构键迁移：TAG + src → TAG + dst。
    /// 不支持 copy（Redis RENAME 是 move 语义）。分片感知：整结构读出后
    /// 重写到 dst（分片布局由 shard_store 重算），src 全部分片清除。
    pub fn rename_user_key(&self, src: &[u8], dst: &[u8]) {
        // plan56 P0：RENAME 双侧树失效——src 键将消失、dst 旧树（若同名键
        // 之前是大 zset）作废；dst 的新树按需重建（门槛检查在建树侧）。
        zset_tree_invalidate(self.engine, self.ns, src);
        zset_tree_invalidate(self.engine, self.ns, dst);
        // 写主键
        if let Ok(Some(v)) = self.engine.get(self.ns, src) {
            let _ = self.engine.insert(self.ns, dst, &v);
            let _ = self.engine.remove(self.ns, src);
        }
        // plan47 W3：先迁 Hash/ZSet（hash_store/zset_store 会同步 dst 的
        // member key + 计数器），再清 src 全部分量——member key 前缀
        // `<TAG><src><RS>...` 不在 4 类 TAG_* 键的覆盖内，必须显式枚举清除
        //（rename_preserves_structure 测试实锤：HGET src 旧 field 复活）。
        let h = self.hash_load(src);
        if !h.is_empty() {
            let _ = self.hash_store(dst, &h);
        }
        let z = self.zset_load(src);
        if !z.is_empty() {
            let _ = self.zset_store(dst, &z);
        }
        // 其余结构（List/Set 无 member key）
        let l = self.list_load(src);
        if !l.is_empty() {
            let _ = self.list_store(dst, &l);
        }
        let s = self.set_load(src);
        if !s.is_empty() {
            let _ = self.set_store(dst, &s);
        }
        // 清 src：4 类 TAG_*（chunk 注册表）+ member key（计数器 + 全部
        // field/member 引擎 key）+ TTL
        self.purge_user_key(TAG_HASH, src, &h.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>());
        self.purge_user_key(TAG_ZSET, src, &z.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>());
        for tag in [TAG_LIST, TAG_SET] {
            let _ = self.shard_remove(tag, src);
        }
        // TTL 键：8 字节 BE 毫秒，迁移到 dst
        if let Some(b) = self.load(TAG_TTL, src) {
            let _ = self.store(TAG_TTL, dst, Some(&b));
            let _ = self.store(TAG_TTL, src, None);
        }
    }

    /// 清除 user key 在指定 TAG 下的全部分量：注册表（shard_remove）+
    /// 计数器键 + 每个 member/field 的引擎 key（plan47 W3 混合存储）。
    pub(crate) fn purge_user_key(&self, tag: u8, key: &[u8], members: &[Vec<u8>]) {
        let _ = self.shard_remove(tag, key);
        self.clear_counter(tag, key);
        for m in members {
            let mk = member_key(tag, key, b'f', m);
            let _ = self.engine.remove(self.ns, &mk);
            let mk2 = member_key(tag, key, b'm', m);
            let _ = self.engine.remove(self.ns, &mk2);
        }
    }

    /// 读绝对过期时间戳（ms since epoch）；不存在 → None
    pub fn ttl_load(&self, key: &[u8]) -> Option<u64> {
        let raw = self.load(TAG_TTL, key)?;
        if raw.len() != 8 {
            return None;
        }
        Some(u64::from_be_bytes(raw.try_into().unwrap()))
    }

    pub fn ttl_store(&self, key: &[u8], deadline_ms: u64) -> Result<(), String> {
        self.store(TAG_TTL, key, Some(&deadline_ms.to_be_bytes()))
    }

    pub fn ttl_clear(&self, key: &[u8]) -> Result<(), String> {
        self.store(TAG_TTL, key, None)
    }

    /// key 是否已过期（无 TTL → false）
    pub fn is_expired(&self, key: &[u8]) -> bool {
        match self.ttl_load(key) {
            Some(deadline) => now_ms() >= deadline,
            None => false,
        }
    }

    /// 惰性过期：过期则删除主键（string）+ 全部结构键 + TTL 键，返回 true
    pub fn expire_if_due(&self, key: &[u8]) -> bool {
        if !self.is_expired(key) {
            return false;
        }
        let _ = self.engine.remove(self.ns, key);
        for tag in [TAG_HASH, TAG_LIST, TAG_SET, TAG_ZSET] {
            let _ = self.store(tag, key, None);
        }
        let _ = self.ttl_clear(key);
        true
    }
}
