use super::*;
impl<'a> StructureIo<'a> {
    /// 注册表尾追加一个 field/member。注册表编码 = 结构本体编码（Hash 用
    /// hash_encode 带 value；ZSet 用 zset_encode 带 score）——与旧格式整写
    /// 完全同构，HGETALL/ZRANGE 的 fallback 值有地方放。无序追加（枚举
    /// 不承诺序；ZSet 读侧恒排序）。
    pub(crate) fn registry_append<T>(
        &self,
        tag: u8,
        key: &[u8],
        item: T,
        encode_one: impl Fn(&[T]) -> Vec<u8>,
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
    ) -> Result<(), String> {
        let first = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten();
        match first {
            None => {
                // 全新：单 chunk 旧格式
                let enc = encode_one(&[item]);
                self.store_raw(tag, key, &enc)
            }
            Some(raw) => {
                if raw.len() < 6 || raw[..2] != CHUNK_MAGIC {
                    // 旧格式：解码 + 追加；超 CHUNK_SIZE 则升级分片
                    let mut items = decode_one(&raw).ok_or("registry corrupt")?;
                    items.push(item);
                    if items.len() <= CHUNK_SIZE {
                        return self.store_raw(tag, key, &encode_one(&items));
                    }
                    let chunks: Vec<&[T]> = items.chunks(CHUNK_SIZE).collect();
                    let n = chunks.len() as u32;
                    let mut c0 = Vec::new();
                    c0.extend_from_slice(&CHUNK_MAGIC);
                    c0.extend_from_slice(&n.to_be_bytes());
                    c0.extend_from_slice(&encode_one(chunks[0]));
                    self.store_raw(tag, key, &c0)?;
                    for (ci, ch) in chunks.iter().enumerate().skip(1) {
                        self.engine
                            .insert(self.ns, &chunk_key(tag, key, ci as u32), &encode_one(ch))
                            .map_err(|e| format!("{e:?}"))?;
                    }
                    Ok(())
                } else {
                    // 分片格式：末 chunk 未满则追加，满则新开 chunk
                    let n = u32::from_be_bytes(raw[2..6].try_into().unwrap_or([0, 0, 0, 1]));
                    let last_ci = n - 1;
                    let last_raw = if last_ci == 0 {
                        raw[6..].to_vec()
                    } else {
                        self.engine
                            .get(self.ns, &chunk_key(tag, key, last_ci))
                            .ok()
                            .flatten()
                            .ok_or("registry tail missing")?
                    };
                    let mut items = decode_one(&last_raw).ok_or("registry corrupt")?;
                    if items.len() >= CHUNK_SIZE {
                        // 满了：末 chunk 原样 + 新开 chunk
                        let nk = chunk_key(tag, key, n);
                        self.engine
                            .insert(self.ns, &nk, &encode_one(std::slice::from_ref(&item)))
                            .map_err(|e| format!("{e:?}"))?;
                        // chunk_count +1：重写 chunk 0 头
                        let mut c0 = Vec::new();
                        c0.extend_from_slice(&CHUNK_MAGIC);
                        c0.extend_from_slice(&(n + 1).to_be_bytes());
                        c0.extend_from_slice(&raw[6..]);
                        return self.store_raw(tag, key, &c0);
                    }
                    items.push(item);
                    self.write_chunk(tag, key, last_ci, n, &items, encode_one)
                }
            }
        }
    }

    /// 注册表移除条目（chunk 内 retain + 重写所在 chunk）。
    /// 泛型：Hash 用 hash_decode（field+value 对），ZSet 用 zset_decode
    /// （score+member 对）——按 member/field 比对，命中所在 chunk 重写。
    pub(crate) fn registry_remove<T>(
        &self,
        tag: u8,
        key: &[u8],
        member: &[u8],
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
        matches_item: impl Fn(&T, &[u8]) -> bool,
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        let first = match self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            Some(f) => f,
            None => return Ok(()), // 无注册表（纯旧数据）无事可做
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = decode_one(&first).ok_or("registry corrupt")?;
            let before = items.len();
            items.retain(|e| !matches_item(e, member));
            if items.len() == before {
                return Ok(());
            }
            if items.is_empty() {
                return Ok(()); // 全空由调用方清键
            }
            return self.store_raw(tag, key, &encode_one(&items));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                match self.engine.get(self.ns, &chunk_key(tag, key, ci)).ok().flatten() {
                    Some(r) => r,
                    None => continue,
                }
            };
            let mut items = match decode_one(&raw) {
                Some(it) => it,
                None => continue,
            };
            let before = items.len();
            items.retain(|e| !matches_item(e, member));
            if items.len() != before {
                return self.write_chunk(tag, key, ci, n, &items, encode_one);
            }
        }
        Ok(())
    }

    /// 注册表批量 member 删除：全部 chunk 单趟（每 chunk 解码一次、
    /// HashSet 命中过滤、有变化才回写）。与逐个 registry_remove×K 的差异：
    /// K×O(总条目) 扫描 → O(总条目) 单趟——树路径 ZREMRANGE*/ZPOP* 的
    /// 受害集可达千级，逐删是病态成本。全空由调用方清键（同 registry_remove）。
    pub(crate) fn registry_remove_batch<T>(
        &self,
        tag: u8,
        key: &[u8],
        members: &std::collections::HashSet<Vec<u8>>,
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
        member_of: impl Fn(&T) -> &[u8],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        let first = match self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            Some(f) => f,
            None => return Ok(()), // 无注册表（纯旧数据）无事可做
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = decode_one(&first).ok_or("registry corrupt")?;
            let before = items.len();
            items.retain(|e| !members.contains(member_of(e)));
            if items.len() == before || items.is_empty() {
                // 无命中：无事；全空：头键留待调用方按计数塌缩面清
                return Ok(());
            }
            return self.store_raw(tag, key, &encode_one(&items));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                match self.engine.get(self.ns, &chunk_key(tag, key, ci)).ok().flatten() {
                    Some(r) => r,
                    None => continue,
                }
            };
            let mut items = match decode_one(&raw) {
                Some(it) => it,
                None => continue,
            };
            let before = items.len();
            items.retain(|e| !members.contains(member_of(e)));
            if items.len() != before {
                self.write_chunk(tag, key, ci, n, &items, &encode_one)?;
            }
        }
        Ok(())
    }

    /// 整写路径的 member key 对齐（plan47 W3 双源一致性 + 缩容残留修复）。
    /// 两态：目标集与现状同量（等量替换语义，写侧唯一来源）→ 只写不扫，
    /// 与旧 sync_member_keys 同价；不等（缩容整写：ZPOPMIN/ZREMRANGE* W0
    /// 路径 drain 后回写）→ diff 扫旧 member key，多删少写——残留 member
    /// key 会让后续 ZADD 误判 existed（只更新 member key 不进注册表），
    /// ZSCORE 已删成员返陈旧分，树/权威双源撕裂，必须清。
    /// 计数器同步为准确值（两态同）。
    pub(crate) fn sync_member_keys_diff<T>(
        &self,
        tag: u8,
        key: &[u8],
        items: &[T],
        load_old: impl FnOnce() -> Vec<Vec<u8>>,
        mk_of_member: impl Fn(&[u8]) -> Vec<u8>,
        mk_of: impl Fn(&T) -> Vec<u8>,
        val_of: impl Fn(&T) -> Vec<u8>,
    ) {
        if items.len() != (self.counter_get(tag, key) & !DIRTY_MARK) as usize {
            let old: std::collections::HashSet<Vec<u8>> = load_old().into_iter().collect();
            let new_keys: std::collections::HashSet<Vec<u8>> = items.iter().map(&mk_of).collect();
            for stale in old.difference(&new_keys) {
                let _ = self.engine.remove(self.ns, &mk_of_member(stale));
            }
        }
        for it in items {
            let mk = mk_of(it);
            let _ = self.engine.insert(self.ns, &mk, &val_of(it));
        }
        let _ = self.counter_set(tag, key, items.len() as u64);
    }

    /// 写单个 chunk（ci=0 时带魔数头）
    pub(crate) fn write_chunk<T>(
        &self,
        tag: u8,
        key: &[u8],
        ci: u32,
        _n: u32,
        chunk: &[T],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        if ci == 0 {
            let mut c0 = Vec::new();
            c0.extend_from_slice(&CHUNK_MAGIC);
            c0.extend_from_slice(&_n.to_be_bytes());
            c0.extend_from_slice(&encode_one(chunk));
            self.store_raw(tag, key, &c0)
        } else {
            let ck = chunk_key(tag, key, ci);
            let encoded = encode_one(chunk);
            self.engine
                .insert(self.ns, &ck, &encoded)
                .map(|_| ())
                .map_err(|e| format!("chunk write failed: {e:?}"))
        }
    }
}
