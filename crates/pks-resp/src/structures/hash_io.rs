use super::*;
impl<'a> StructureIo<'a> {
    /// HGET 摊平点读 O(1)：直接读 member key。旧数据（无 member key）由
    /// 调用方 fallback 到 hash_load（混合过渡期：读路径双源，见 hget）。
    pub(crate) fn hget_flat(&self, key: &[u8], field: &[u8]) -> Option<Vec<u8>> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        self.engine.get(self.ns, &mk).ok().flatten()
    }

    /// HSET 摊平点写 O(1)：member key 存 value + 计数器维护。
    /// 注册表（chunk）一致性：新 field 时同步 append 到注册表尾 chunk
    /// （write_chunk 已支持）；既有 field 只改 member key，注册表不动。
    /// 返回 Some(added)。
    pub(crate) fn hset_flat(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        let existed = self.engine.get(self.ns, &mk).ok().flatten().is_some();
        if existed {
            // 值更新：先置位后写 member key（崩溃顺序契约①——多脏不漏脏）
            self.counter_mark_dirty(TAG_HASH, key).ok()?;
            self.engine.insert(self.ns, &mk, value).ok()?;
        } else {
            // 新 field：注册表先行（契约②）——append 条目自带新值，任何中间
            // 崩溃点枚举与点读都一致可见；member key 后落（miss 走 fallback）。
            self.registry_append(
                TAG_HASH,
                key,
                (field.to_vec(), value.to_vec()),
                hash_encode,
                hash_decode,
            )
            .ok()?;
            self.counter_adjust_keep_dirty(TAG_HASH, key, 1).ok()?;
            self.engine.insert(self.ns, &mk, value).ok()?;
        }
        Some(if existed { 0 } else { 1 })
    }

    /// HDEL 摊平点删 O(1)：删 member key + 计数器 -1。
    /// 注册表条目懒标记（本实现：HDEL 同时从注册表删——为保证 HGETALL
    /// 无孤儿，代价是一次 chunk 重写；点删频率高但注册表删除只在删时发生，
    /// 平均仍 O(chunk) 而非 O(N)。全空时整键清理）。
    pub(crate) fn hdel_flat(&self, key: &[u8], field: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        let existed = self.engine.get(self.ns, &mk).ok().flatten().is_some();
        if !existed {
            return Some(0);
        }
        self.engine.remove(self.ns, &mk).ok()?;
        self.counter_adjust_keep_dirty(TAG_HASH, key, -1).ok()?;
        self.registry_remove(
            TAG_HASH,
            key,
            field,
            hash_decode,
            |(f, _), m| f == m,
            hash_encode,
        )
        .ok()?;
        let new_n = self.counter_get(TAG_HASH, key) & !DIRTY_MARK;
        if new_n == 0 {
            // Redis 语义：最后一个 field 删掉后 hash 键消失
            self.delete_user_key(key);
        }
        Some(1)
    }

    /// 全量读（双源合并，plan47 W3）：注册表提供 field 清单，值优先取
    /// member key（摊平点写的事实源），miss 用注册表内嵌值（旧数据）。
    /// 不合并的后果：整写路径（load→改→store）会把注册表旧值当新值写回，
    /// zincrby 测试实锤（alice 15 被打回 10）。成本 = N 次点查（内存哈希
    /// ~百 ns 级），全量读本来就 O(N)。
    /// 崩溃契约②：注册表重复 field 由去重收敛（首现序 + 末值）。
    pub fn hash_load(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let raw = self.shard_load(TAG_HASH, key, hash_decode).unwrap_or_default();
        let mut pos: std::collections::HashMap<Vec<u8>, usize> =
            std::collections::HashMap::with_capacity(raw.len());
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(raw.len());
        for (f, v_reg) in raw {
            let v = self
                .engine
                .get(self.ns, &member_key(TAG_HASH, key, b'f', &f))
                .ok()
                .flatten()
                .unwrap_or(v_reg);
            match pos.entry(f.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].1 = v,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(out.len());
                    out.push((f, v));
                }
            }
        }
        out
    }

    /// Hash 枚举视图（对拍回归 29-🟠-10）：注册表干净（无新鲜度位）→ 直接
    /// 返回注册表值（**零 member key 点查**，枚举与改造前同价）；脏 → 合并读。
    /// 纯读消费面（HGETALL/HKEYS/HVALS/SCAN）用它；读改写整写的路径继续用
    /// hash_load（合并读语义不动，29-🔴-6）。崩溃契约②的重复条目用
    /// **计数器门控去重**：条目数==计数 → 正常路径必无重复（新 field 同步
    /// +1/删除同步 -1），跳过去重零成本；不等（崩溃残留/漂移）才付去重价
    /// ——对拍实测无条件 HashSet 去重把干净态 ZRANGE 从 736K 压到 40K。
    pub fn hash_load_view(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let counter = self.counter_get(TAG_HASH, key);
        if counter & DIRTY_MARK != 0 {
            return self.hash_load(key);
        }
        let raw = self.shard_load(TAG_HASH, key, hash_decode).unwrap_or_default();
        if raw.len() as u64 == counter {
            return raw;
        }
        dedup_pairs_keep_last(raw)
    }

    pub fn hash_store(&self, key: &[u8], map: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        if map.is_empty() {
            // Redis 语义：最后一个 field 删除后 hash 键自动消失。
            // 计数器一并清（否则残留计数 + 新鲜度位污染下一个新建 hash——
            // ZCARD 虚高 + 枚举永久走合并读慢路径）。
            self.clear_counter(TAG_HASH, key);
            self.shard_remove(TAG_HASH, key)
        } else {
            // plan47 W3：整写路径同步 member key（摊平点读的事实源）。
            // 否则 HMSET 后 HGET（摊平）读到旧值/fallback，且后续单 field
            // HSET 会把既有 field 判成新增（计数器膨胀）——zadd_zrange
            // 测试实锤（ZADD 多对后单对返回 :1 应为 :0）。
            self.sync_member_keys_diff(
                TAG_HASH,
                key,
                map,
                || {
                    self.shard_load(TAG_HASH, key, hash_decode)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(f, _)| f)
                        .collect()
                },
                |f| member_key(TAG_HASH, key, b'f', f),
                |m| member_key(TAG_HASH, key, b'f', &m.0),
                |m| m.1.clone(),
            );
            self.shard_store(TAG_HASH, key, map, hash_encode)
        }
    }

    /// HGET：摊平点读 O(1)；member key miss 时 fallback 注册表（旧数据/
    /// 整写路径产生的数据）。枚举读 hash_load 由命令层另行调用。
    pub fn hget_mixed(&self, key: &[u8], field: &[u8]) -> Option<Vec<u8>> {
        if let Some(v) = self.hget_flat(key, field) {
            return Some(v);
        }
        // fallback：注册表（chunk）里找
        self.hash_load(key)
            .into_iter()
            .find(|(f, _)| f == field)
            .map(|(_, v)| v)
    }

    /// HSET 单 field（混合路径）：摊平点写 O(1)。同键分片锁串行化
    /// （29-🟠-11：并发丢写修复——registry/counter 读改写序列不可被打断）。
    pub fn hset_mixed(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        self.hset_flat(key, field, value)
    }

    /// HDEL 单/多 field（混合路径）。同键分片锁（29-🟠-11）。
    pub fn hdel_mixed(&self, key: &[u8], fields: &[Vec<u8>]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        let mut removed = 0i64;
        for f in fields {
            removed += self.hdel_flat(key, f)?;
        }
        Some(removed)
    }

    /// HLEN O(1)：计数器优先（**掩掉新鲜度位**——DIRTY_MARK 占最高位，不掩
    /// 会把 2^63 级别当元素数返回）；无计数器（旧数据）时 fallback 注册表计数
    /// 并回写计数器（读时校准；无计数器即无脏位，写干净值安全）。
    pub fn hlen_mixed(&self, key: &[u8]) -> u64 {
        let mut k = internal_key(TAG_HASH, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let has_counter = self
            .engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .is_some();
        if has_counter {
            return self.counter_get(TAG_HASH, key) & !DIRTY_MARK;
        }
        // 无计数器：注册表计数 + 回写校准
        let n = self.hash_load(key).len() as u64;
        if n > 0 {
            let _ = self.counter_set(TAG_HASH, key, n);
        }
        n
    }

    /// HEXISTS O(1)：member key 存在性 + 注册表 fallback。
    pub fn hexists_mixed(&self, key: &[u8], field: &[u8]) -> bool {
        if self.hget_flat(key, field).is_some() {
            return true;
        }
        self.hash_load(key).iter().any(|(f, _)| f == field)
    }

    /// HINCRBY（混合路径）：member key 读改写 O(1)。同键分片锁（29-🟠-11）。
    /// 返回 Some(Ok(new)) / Some(Err(原因)) / None=内部错误。
    pub fn hincrby_mixed(&self, key: &[u8], field: &[u8], delta: i64) -> Option<Result<i64, String>> {
        let _g = registry_shard(TAG_HASH, key).lock();
        let cur: i64 = match self.hget_mixed(key, field) {
            Some(v) => match String::from_utf8_lossy(&v).parse() {
                Ok(n) => n,
                Err(_) => return Some(Err("hash value is not an integer".into())),
            },
            None => 0,
        };
        let new = cur.wrapping_add(delta);
        self.hset_flat(key, field, new.to_string().as_bytes())?;
        Some(Ok(new))
    }

    /// HSETNX（混合路径）：member key 存在性拒绝。同键分片锁（29-🟠-11）。
    pub fn hsetnx_mixed(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        if self.hexists_mixed(key, field) {
            return Some(0);
        }
        self.hset_flat(key, field, value)?;
        Some(1)
    }
}
