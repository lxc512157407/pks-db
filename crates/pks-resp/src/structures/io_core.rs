use super::*;
pub struct StructureIo<'a> {
    pub engine: &'a PksEngine,
    pub ns: &'a str,
}


impl<'a> StructureIo<'a> {
    /// 分片读：chunk 0 带 `MAGIC(2B) + chunk_count(u32)` 头；无魔数即旧
    /// 单键格式，整体解码。存量数据零迁移。
    pub(crate) fn shard_load<T>(
        &self,
        tag: u8,
        key: &[u8],
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
    ) -> Option<Vec<T>> {
        let first = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten()?;
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            // 旧单键格式（无魔数头）：整体解码
            return decode_one(&first);
        }
        let chunk_count = u32::from_be_bytes(first[2..6].try_into().ok()?);
        let mut out = decode_one(&first[6..])?;
        for ci in 1..chunk_count {
            let raw = self
                .engine
                .get(self.ns, &chunk_key(tag, key, ci))
                .ok()
                .flatten()?;
            out.extend(decode_one(&raw)?);
        }
        Some(out)
    }

    /// 分片写：≤CHUNK_SIZE 落旧单键格式（兼容）；>CHUNK_SIZE 写
    /// chunk 0（MAGIC + count 头 + 第一分片体）+ chunk 1..N 裸体。
    /// 缩容时清掉旧的多余尾片。
    pub(crate) fn shard_store<T>(
        &self,
        tag: u8,
        key: &[u8],
        items: &[T],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        if items.len() <= CHUNK_SIZE {
            // 小结构：旧单键格式。若此前是分片（缩容），先清尾片
            self.clear_stale_shards(tag, key, 1);
            return self.store(tag, key, Some(&encode_one(items)));
        }
        let chunks: Vec<&[T]> = items.chunks(CHUNK_SIZE).collect();
        let n = chunks.len() as u32;
        self.clear_stale_shards(tag, key, n);

        // chunk 0：MAGIC + chunk_count + 第一分片体
        let mut c0 = Vec::with_capacity(6 + items.len() * 8);
        c0.extend_from_slice(&CHUNK_MAGIC);
        c0.extend_from_slice(&n.to_be_bytes());
        c0.extend_from_slice(&encode_one(chunks[0]));
        self.store_raw(tag, key, &c0)?;
        for (ci, chunk) in chunks.iter().enumerate().skip(1) {
            let ck = chunk_key(tag, key, ci as u32);
            let encoded = encode_one(chunk);
            self.engine
                .insert(self.ns, &ck, &encoded)
                .map_err(|e| format!("chunk store failed: {e:?}"))?;
        }
        Ok(())
    }

    /// 清除超出 keep_n 的旧尾片（缩容残留）。读旧头拿旧 chunk 数：
    /// 无魔数（旧单键格式）无尾片可清，直接返回。
    pub(crate) fn clear_stale_shards(&self, tag: u8, key: &[u8], keep_n: u32) {
        if let Some(old) = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            if old.len() >= 6 && old[..2] == CHUNK_MAGIC {
                let old_n = u32::from_be_bytes(
                    old[2..6].try_into().unwrap_or([0, 0, 0, 1]),
                );
                for ci in keep_n..old_n {
                    let _ = self.engine.remove(self.ns, &chunk_key(tag, key, ci));
                }
            }
        }
    }

    /// 裸写内部键（不区分结构存在性——分片内部用）
    pub(crate) fn store_raw(&self, tag: u8, key: &[u8], val: &[u8]) -> Result<(), String> {
        let ik = internal_key(tag, key);
        self.engine
            .insert(self.ns, &ik, val)
            .map(|_| ())
            .map_err(|e| format!("store failed: {e:?}"))
    }

    /// 删除结构的全部分片（含缩容后残留）
    pub(crate) fn shard_remove(&self, tag: u8, key: &[u8]) -> Result<(), String> {
        // 先读头拿 chunk 数，清全部尾片
        if let Some(first) = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            if first.len() >= 6 && first[..2] == CHUNK_MAGIC {
                let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
                for ci in 1..n {
                    let _ = self.engine.remove(self.ns, &chunk_key(tag, key, ci));
                }
            }
        }
        self.store(tag, key, None)
    }

    pub fn new(engine: &'a PksEngine, ns: &'a str) -> Self {
        Self { engine, ns }
    }

    /// 读整个结构（不存在 → 空 Vec；解码失败视作不存在——防脏数据 panic）
    pub fn load(&self, tag: u8, key: &[u8]) -> Option<Vec<u8>> {
        self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten()
    }

    /// 写整个结构（None = 删除结构键）
    pub fn store(&self, tag: u8, key: &[u8], encoded: Option<&[u8]>) -> Result<(), String> {
        let ik = internal_key(tag, key);
        match encoded {
            Some(v) => self
                .engine
                .insert(self.ns, &ik, v)
                .map(|_| ())
                .map_err(|e| format!("store failed: {e:?}")),
            None => {
                self.engine.remove(self.ns, &ik).map(|_| ()).map_err(|e| format!("remove failed: {e:?}"))
            }
        }
    }

    pub fn exists(&self, tag: u8, key: &[u8]) -> bool {
        self.load(tag, key).is_some()
    }

    /// 计数器读：8 字节 BE；无计数器返回 0
    pub(crate) fn counter_get(&self, tag: u8, key: &[u8]) -> u64 {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        self.engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .filter(|v| v.len() == 8)
            .map(|v| u64::from_be_bytes(v.try_into().unwrap()))
            .unwrap_or(0)
    }

    /// 计数器写
    pub(crate) fn counter_set(&self, tag: u8, key: &[u8], n: u64) -> Result<(), String> {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        self.engine
            .insert(self.ns, &k, &n.to_be_bytes())
            .map(|_| ())
            .map_err(|e| format!("counter store failed: {e:?}"))
    }

    /// 注册表是否滞后（新鲜度位已置）。无计数器 = 纯旧数据 = 注册表即权威。
    pub(crate) fn counter_is_dirty(&self, tag: u8, key: &[u8]) -> bool {
        self.counter_get(tag, key) & DIRTY_MARK != 0
    }

    /// 置新鲜度位（计数值不变）。已置位则跳过写（幂等）。
    pub(crate) fn counter_mark_dirty(&self, tag: u8, key: &[u8]) -> Result<(), String> {
        let raw = self.counter_get(tag, key);
        if raw & DIRTY_MARK != 0 {
            return Ok(());
        }
        self.counter_set(tag, key, raw | DIRTY_MARK)
    }

    /// 计数 ±delta 且**保位**（删除/新增不清新鲜度标记；清位只归整写）。
    pub(crate) fn counter_adjust_keep_dirty(&self, tag: u8, key: &[u8], delta: i64) -> Result<(), String> {
        let raw = self.counter_get(tag, key);
        let base = (raw & !DIRTY_MARK) as i64;
        let new = (base + delta).max(0) as u64;
        self.counter_set(tag, key, (raw & DIRTY_MARK) | new)
    }

    /// 清计数器键（整写空集 / purge 生命周期面）
    pub(crate) fn clear_counter(&self, tag: u8, key: &[u8]) {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let _ = self.engine.remove(self.ns, &k);
    }

    pub fn list_load(&self, key: &[u8]) -> Vec<Vec<u8>> {
        self.shard_load(TAG_LIST, key, list_decode).unwrap_or_default()
    }

    pub fn list_store(&self, key: &[u8], items: &[Vec<u8>]) -> Result<(), String> {
        if items.is_empty() {
            self.shard_remove(TAG_LIST, key)
        } else {
            self.shard_store(TAG_LIST, key, items, list_encode)
        }
    }

    pub fn set_load(&self, key: &[u8]) -> std::collections::HashSet<Vec<u8>> {
        let raw = self.shard_load(TAG_SET, key, list_decode).unwrap_or_default();
        raw.into_iter().collect()
    }

    pub fn set_store(&self, key: &[u8], set: &std::collections::HashSet<Vec<u8>>) -> Result<(), String> {
        if set.is_empty() {
            self.shard_remove(TAG_SET, key)
        } else {
            let items: Vec<Vec<u8>> = set.iter().cloned().collect();
            self.shard_store(TAG_SET, key, &items, list_encode)
        }
    }
}
