//! RESP 数据结构（Hash/List/Set/ZSet）的编码与底层读写。
//!
//! 设计（P2，单键整存整取）：
//! - 每个结构存一个 KV：键 = `<TAG><user_key>`，值 = TLV 序列化的整个结构体
//! - TAG 用控制字节 0x01-0x04（string 键空间不使用控制字节前缀——用户键以
//!   控制字节开头的边缘冲突 P2 接受，见 lib.rs 边界）
//! - 读-改-写整结构：ephemeral 全内存下 1K field 规模序列化 ~µs 级；
//!   大结构优化（逐 field 子键 + 前缀扫描）留 P3
//! - TTL 元键：`0x05<key>` → 8 字节 BE 毫秒绝对时间戳；惰性过期（读时查）

use pks_bitcask::bitcask::engine::PksEngine;

/// 结构类型标记字节（也是内部键前缀）
pub(crate) const TAG_HASH: u8 = 0x01;
pub(crate) const TAG_LIST: u8 = 0x02;
pub(crate) const TAG_SET: u8 = 0x03;
pub(crate) const TAG_ZSET: u8 = 0x04;
pub(crate) const TAG_TTL: u8 = 0x05;

/// 内部键构造：TAG + user_key
pub(crate) fn internal_key(tag: u8, key: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + key.len());
    k.push(tag);
    k.extend_from_slice(key);
    k
}

/// 用户键是否以保留控制字节开头（禁止——防伪造内部键）
pub(crate) fn is_reserved_key(key: &[u8]) -> bool {
    key.first().is_some_and(|b| (0x01..=0x05).contains(b))
}

// ============ TLV 编解码 ============

/// 读 u32（BE）
fn read_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    if *pos + 4 > buf.len() {
        return None;
    }
    let v = u32::from_be_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    Some(v)
}

/// 读一个 bytes 字段：u32 len + payload
fn read_bytes(buf: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    let len = read_u32(buf, pos)? as usize;
    if *pos + len > buf.len() {
        return None;
    }
    let v = buf[*pos..*pos + len].to_vec();
    *pos += len;
    Some(v)
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn write_bytes(out: &mut Vec<u8>, b: &[u8]) {
    write_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

// ============ Hash ============

/// Hash 编码：count + [len field len value]*
pub(crate) fn hash_encode(map: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + map.len() * 16);
    write_u32(&mut out, map.len() as u32);
    for (f, v) in map {
        write_bytes(&mut out, f);
        write_bytes(&mut out, v);
    }
    out
}

/// Hash 解码（保持编码序 = 插入序）
pub(crate) fn hash_decode(buf: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let f = read_bytes(buf, &mut pos)?;
        let v = read_bytes(buf, &mut pos)?;
        out.push((f, v));
    }
    Some(out)
}

// ============ List ============

/// List 编码：count + [len elem]*
pub(crate) fn list_encode(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 12);
    write_u32(&mut out, items.len() as u32);
    for e in items {
        write_bytes(&mut out, e);
    }
    out
}

pub(crate) fn list_decode(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_bytes(buf, &mut pos)?);
    }
    Some(out)
}

// ============ ZSet ============

/// ZSet 编码：count + [f64_bits(u64 BE) len member]*
pub(crate) fn zset_encode(items: &[(f64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 20);
    write_u32(&mut out, items.len() as u32);
    for (score, m) in items {
        out.extend_from_slice(&score.to_bits().to_be_bytes());
        write_bytes(&mut out, m);
    }
    out
}

pub(crate) fn zset_decode(buf: &[u8]) -> Option<Vec<(f64, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 8 > buf.len() {
            return None;
        }
        let bits = u64::from_be_bytes(buf[pos..pos + 8].try_into().unwrap());
        pos += 8;
        let score = f64::from_bits(bits);
        let m = read_bytes(buf, &mut pos)?;
        out.push((score, m));
    }
    Some(out)
}

// ============ 引擎读写 helper ============

/// chunk 化阈值：field/member/元素数超过此值的结构分片存储。
///
/// 背景（plan47 W2，实测驱动）：单键整存整取在 1K field 规模尚可（µs 级），
/// 但 HSET/ZADD/LPUSH 是 load-modify-store 整结构——O(对象大小)。bench 实测
/// 100 成员/键时 ZADD 落后 Redis 1.66x，且差距随对象规模放大（1 万元素的
/// hash 每次 HSET 要重写全部 1 万元素）。
///
/// chunk 化：结构按 CHUNK_SIZE 切片存多个 KV，写操作只重写命中的那个 chunk
/// ——O(对象大小) 变 O(CHUNK_SIZE)。读整结构（HGETALL/ZRANGE 全量）时跨
/// chunk 拼接，成本与整存相同（读侧本来就要全量物化）。
///
/// 键布局：`<TAG><user_key>` 存 chunk 0（编码不变，向后兼容）；chunk N>0 存
/// `<TAG><user_key>\x1f<N 的 8 位十进制>`。\x1f（unit separator）不与用户键
/// 冲突（is_reserved_key 只拦首字节 TAG，分片后缀在尾部）。
///
/// 元数据：chunk 0 的编码头部加 chunk_count 前缀（见 chunked_encode），
/// 旧格式（无前缀）识别为单 chunk——存量数据零迁移。
const CHUNK_SIZE: usize = 64;

/// chunk 后缀分隔字节
const CHUNK_SEP: u8 = 0x1f;

/// 分片格式的魔数头（2 字节，BE）。旧单键格式以 u32 count 开头——首字节
/// 是 count 的高位字节，小 count（<16M）时恒为 0x00，与魔数 0xC5C5 不撞。
/// 之所以要显式标记：count 头方案有格式歧义（count=10 的旧格式会被误读
/// 成"10 个分片"），测试实锤（缩容后读回 0 行）。
const CHUNK_MAGIC: [u8; 2] = [0xC5, 0xC5];

/// 分片键：TAG + user_key + 0x1f + 8 位十进制 chunk 序号
fn chunk_key(tag: u8, key: &[u8], chunk: u32) -> Vec<u8> {
    let mut k = internal_key(tag, key);
    k.push(CHUNK_SEP);
    k.extend_from_slice(format!("{chunk:08}").as_bytes());
    k
}

/// 结构读写 trait 面向 handlers 收口：读整结构 / 写整结构 / 结构存在性。
/// ns 随构造传入（A.19 SELECT 多库——结构键与主键同库隔离）
pub(crate) struct StructureIo<'a> {
    pub engine: &'a PksEngine,
    pub ns: &'a str,
}

impl<'a> StructureIo<'a> {
    /// 分片读：chunk 0 带 `MAGIC(2B) + chunk_count(u32)` 头；无魔数即旧
    /// 单键格式，整体解码。存量数据零迁移。
    fn shard_load<T>(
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
    fn shard_store<T>(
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
    fn clear_stale_shards(&self, tag: u8, key: &[u8], keep_n: u32) {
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
    fn store_raw(&self, tag: u8, key: &[u8], val: &[u8]) -> Result<(), String> {
        let ik = internal_key(tag, key);
        self.engine
            .insert(self.ns, &ik, val)
            .map(|_| ())
            .map_err(|e| format!("store failed: {e:?}"))
    }

    /// 删除结构的全部分片（含缩容后残留）
    fn shard_remove(&self, tag: u8, key: &[u8]) -> Result<(), String> {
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

    // ---- Hash ----

    pub fn hash_load(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.shard_load(TAG_HASH, key, hash_decode).unwrap_or_default()
    }

    pub fn hash_store(&self, key: &[u8], map: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        if map.is_empty() {
            // Redis 语义：最后一个 field 删除后 hash 键自动消失
            self.shard_remove(TAG_HASH, key)
        } else {
            self.shard_store(TAG_HASH, key, map, hash_encode)
        }
    }

    /// HSET 增量写（plan47 W2 核心）：只读-改-写 field 命中的 chunk。
    ///
    /// 与 `hash_load + hash_store` 整读写相比：大 hash（N field）的单次 HSET
    /// 从 O(N) 降为 O(CHUNK_SIZE + 定位扫描)。定位 = 遍历各 chunk 解码找
    /// field（最坏仍 O(N)，但只解码不做行物化拼接；ephemeral 内存下解码
    /// 是 memcpy 级）。追加新 field 时只写最后一个 chunk（不满则追加，
    /// 满则新开 chunk）。
    ///
    /// 返回 Some(added)（1=新 field，0=更新既有值）；None = 内部错误。
    pub fn hash_set_field(
        &self,
        key: &[u8],
        field: &[u8],
        value: &[u8],
    ) -> Option<i64> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_HASH, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            // 新 hash：单 chunk 旧格式直写（≤CHUNK_SIZE 恒成立）
            let map = vec![(field.to_vec(), value.to_vec())];
            self.hash_store(key, &map).ok()?;
            return Some(1);
        };
        // 旧单键格式（无魔数）：结构 ≤CHUNK_SIZE，整读写即 chunk 语义
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut map = hash_decode(&first)?;
            let mut added = 0i64;
            match map.iter_mut().find(|(f, _)| f == field) {
                Some(slot) => slot.1 = value.to_vec(),
                None => {
                    map.push((field.to_vec(), value.to_vec()));
                    added = 1;
                }
            }
            self.hash_store(key, &map).ok()?;
            return Some(added);
        }
        // 分片格式：逐 chunk 找 field
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_HASH, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = hash_decode(&raw)?;
            if let Some(slot) = chunk.iter_mut().find(|(f, _)| f == field) {
                slot.1 = value.to_vec();
                self.write_chunk(TAG_HASH, key, ci, n, &chunk, hash_encode).ok()?;
                return Some(0);
            }
            // 最后一个 chunk 且未命中且未满：追加
            if ci == n - 1 && chunk.len() < CHUNK_SIZE {
                chunk.push((field.to_vec(), value.to_vec()));
                self.write_chunk(TAG_HASH, key, ci, n, &chunk, hash_encode).ok()?;
                return Some(1);
            }
        }
        // 所有 chunk 都满：整体重排（新开 chunk）——退回整写路径
        let mut all = self.hash_load(key);
        all.push((field.to_vec(), value.to_vec()));
        self.hash_store(key, &all).ok()?;
        Some(1)
    }

    /// 写单个 chunk（ci=0 时带魔数头）
    fn write_chunk<T>(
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

    /// HSETNX：field 不存在才写。返回 Some(1)=写入 / Some(0)=已存在 / None=错误。
    pub fn hash_setnx_field(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_HASH, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            let map = vec![(field.to_vec(), value.to_vec())];
            self.hash_store(key, &map).ok()?;
            return Some(1);
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut map = hash_decode(&first)?;
            if map.iter().any(|(f, _)| f == field) {
                return Some(0);
            }
            map.push((field.to_vec(), value.to_vec()));
            self.hash_store(key, &map).ok()?;
            return Some(1);
        }
        // 分片：field 已存在于任一 chunk 则拒绝；否则追加末 chunk
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_HASH, key, ci))
                    .ok()
                    .flatten()?
            };
            let chunk = hash_decode(&raw)?;
            if chunk.iter().any(|(f, _)| f == field) {
                return Some(0);
            }
            if ci == n - 1 && chunk.len() < CHUNK_SIZE {
                let mut c = chunk;
                c.push((field.to_vec(), value.to_vec()));
                self.write_chunk(TAG_HASH, key, ci, n, &c, hash_encode).ok()?;
                return Some(1);
            }
        }
        // 全满：整写扩容
        let mut all = self.hash_load(key);
        all.push((field.to_vec(), value.to_vec()));
        self.hash_store(key, &all).ok()?;
        Some(1)
    }

    /// HINCRBY：读当前值 + 加 delta + 写回（增量 chunk 定位）。
    /// 返回 Some(new_value)；None=错误。值非法时返回 Err 字符串。
    pub fn hash_incr_field(&self, key: &[u8], field: &[u8], delta: i64) -> Option<Result<i64, String>> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_HASH, key))
            .ok()
            .flatten();
        let read_cur = |map: &[(Vec<u8>, Vec<u8>)]| -> Result<i64, String> {
            match map.iter().find(|(f, _)| f == field) {
                Some((_, v)) => String::from_utf8_lossy(v)
                    .parse::<i64>()
                    .map_err(|_| "hash value is not an integer".to_string()),
                None => Ok(0),
            }
        };
        let Some(first) = first else {
            let new = delta;
            let map = vec![(field.to_vec(), new.to_string().into_bytes())];
            self.hash_store(key, &map).ok()?;
            return Some(Ok(new));
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut map = hash_decode(&first)?;
            let new = match read_cur(&map) {
                Ok(n) => n.wrapping_add(delta),
                Err(e) => return Some(Err(e)),
            };
            match map.iter_mut().find(|(f, _)| f == field) {
                Some(slot) => slot.1 = new.to_string().into_bytes(),
                None => map.push((field.to_vec(), new.to_string().into_bytes())),
            }
            self.hash_store(key, &map).ok()?;
            return Some(Ok(new));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_HASH, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = hash_decode(&raw)?;
            if let Some(slot) = chunk.iter_mut().find(|(f, _)| f == field) {
                let cur: i64 = match String::from_utf8_lossy(&slot.1).parse() {
                    Ok(n) => n,
                    Err(_) => return Some(Err("hash value is not an integer".into())),
                };
                let new = cur.wrapping_add(delta);
                slot.1 = new.to_string().into_bytes();
                self.write_chunk(TAG_HASH, key, ci, n, &chunk, hash_encode).ok()?;
                return Some(Ok(new));
            }
            if ci == n - 1 && chunk.len() < CHUNK_SIZE {
                let new = delta;
                chunk.push((field.to_vec(), new.to_string().into_bytes()));
                self.write_chunk(TAG_HASH, key, ci, n, &chunk, hash_encode).ok()?;
                return Some(Ok(new));
            }
        }
        // 全满：整写扩容
        let mut all = self.hash_load(key);
        let new = match read_cur(&all) {
            Ok(n) => n.wrapping_add(delta),
            Err(e) => return Some(Err(e)),
        };
        match all.iter_mut().find(|(f, _)| f == field) {
            Some(slot) => slot.1 = new.to_string().into_bytes(),
            None => all.push((field.to_vec(), new.to_string().into_bytes())),
        }
        self.hash_store(key, &all).ok()?;
        Some(Ok(new))
    }

    /// ZINCRBY：member 当前分数 + incr 后写回（增量 chunk 定位）。
    /// 返回 Some(Ok(new_score)) / Some(Err(原因)) / None=内部错误。
    pub fn zset_incr_member(&self, key: &[u8], incr: f64, member: &[u8]) -> Option<Result<f64, String>> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_ZSET, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            let items = vec![(incr, member.to_vec())];
            self.zset_store(key, &items).ok()?;
            return Some(Ok(incr));
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = zset_decode(&first)?;
            let new = match items.iter_mut().find(|(_, m)| m == member) {
                Some(slot) => {
                    slot.0 += incr;
                    slot.0
                }
                None => {
                    items.push((incr, member.to_vec()));
                    incr
                }
            };
            if new.is_nan() {
                return Some(Err("increment would produce NaN".into()));
            }
            self.zset_store(key, &items).ok()?;
            return Some(Ok(new));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_ZSET, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = zset_decode(&raw)?;
            if let Some(slot) = chunk.iter_mut().find(|(_, m)| m == member) {
                slot.0 += incr;
                let new = slot.0;
                if new.is_nan() {
                    return Some(Err("increment would produce NaN".into()));
                }
                self.write_chunk(TAG_ZSET, key, ci, n, &chunk, zset_encode).ok()?;
                return Some(Ok(new));
            }
            if ci == n - 1 && chunk.len() < CHUNK_SIZE {
                chunk.push((incr, member.to_vec()));
                self.write_chunk(TAG_ZSET, key, ci, n, &chunk, zset_encode).ok()?;
                return Some(Ok(incr));
            }
        }
        let mut all = self.zset_load(key);
        let new = match all.iter_mut().find(|(_, m)| m == member) {
            Some(slot) => {
                slot.0 += incr;
                slot.0
            }
            None => {
                all.push((incr, member.to_vec()));
                incr
            }
        };
        if new.is_nan() {
            return Some(Err("increment would produce NaN".into()));
        }
        self.zset_store(key, &all).ok()?;
        Some(Ok(new))
    }

    /// HDEL 增量删除（plan47 W2）：只重写 field 命中的 chunk。
    /// 返回 Some(removed)；None = 内部错误。
    /// 全部删空时走 shard_remove（Redis 语义：空 hash 键消失）。
    pub fn hash_del_fields(&self, key: &[u8], fields: &[Vec<u8>]) -> Option<i64> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_HASH, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            return Some(0);
        };
        // 旧单键格式（无魔数）：结构 ≤CHUNK_SIZE，整读写即 chunk 语义
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut map = hash_decode(&first)?;
            let before = map.len();
            map.retain(|(f, _)| !fields.iter().any(|d| d == f));
            let removed = (before - map.len()) as i64;
            if removed > 0 {
                self.hash_store(key, &map).ok()?;
            }
            return Some(removed);
        }
        // 分片格式：逐 chunk 删
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        let mut removed = 0i64;
        let mut total_after = 0usize;
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_HASH, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = hash_decode(&raw)?;
            let before = chunk.len();
            chunk.retain(|(f, _)| !fields.iter().any(|d| d == f));
            removed += (before - chunk.len()) as i64;
            total_after += chunk.len();
            if chunk.len() != before {
                self.write_chunk(TAG_HASH, key, ci, n, &chunk, hash_encode).ok()?;
            }
        }
        // 全空：整键删除（含尾片）
        if total_after == 0 {
            self.shard_remove(TAG_HASH, key).ok()?;
        }
        Some(removed)
    }

    /// ZREM 增量删除：只重写 member 命中的 chunk。语义同 hash_del_fields。
    pub fn zset_remove_members(&self, key: &[u8], members: &[Vec<u8>]) -> Option<i64> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_ZSET, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            return Some(0);
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = zset_decode(&first)?;
            let before = items.len();
            items.retain(|(_, m)| !members.iter().any(|d| d == m));
            let removed = (before - items.len()) as i64;
            if removed > 0 {
                self.zset_store(key, &items).ok()?;
            }
            return Some(removed);
        }
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        let mut removed = 0i64;
        let mut total_after = 0usize;
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_ZSET, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = zset_decode(&raw)?;
            let before = chunk.len();
            chunk.retain(|(_, m)| !members.iter().any(|d| d == m));
            removed += (before - chunk.len()) as i64;
            total_after += chunk.len();
            if chunk.len() != before {
                self.write_chunk(TAG_ZSET, key, ci, n, &chunk, zset_encode).ok()?;
            }
        }
        if total_after == 0 {
            self.shard_remove(TAG_ZSET, key).ok()?;
        }
        Some(removed)
    }

    /// ZADD 增量写：member 命中某 chunk 则改 score，未命中追加末 chunk。
    /// 返回 Some(added)；None = 内部错误。
    pub fn zset_add_member(&self, key: &[u8], score: f64, member: &[u8]) -> Option<i64> {
        let first = self
            .engine
            .get(self.ns, &internal_key(TAG_ZSET, key))
            .ok()
            .flatten();
        let Some(first) = first else {
            let items = vec![(score, member.to_vec())];
            self.zset_store(key, &items).ok()?;
            return Some(1);
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = zset_decode(&first)?;
            let mut added = 0i64;
            match items.iter_mut().find(|(_, m)| m == member) {
                Some(slot) => slot.0 = score,
                None => {
                    items.push((score, member.to_vec()));
                    added = 1;
                }
            }
            self.zset_store(key, &items).ok()?;
            return Some(added);
        }
        let n = u32::from_be_bytes(first[2..6].try_into().ok()?);
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                self.engine
                    .get(self.ns, &chunk_key(TAG_ZSET, key, ci))
                    .ok()
                    .flatten()?
            };
            let mut chunk = zset_decode(&raw)?;
            if let Some(slot) = chunk.iter_mut().find(|(_, m)| m == member) {
                slot.0 = score;
                self.write_chunk(TAG_ZSET, key, ci, n, &chunk, zset_encode).ok()?;
                return Some(0);
            }
            if ci == n - 1 && chunk.len() < CHUNK_SIZE {
                chunk.push((score, member.to_vec()));
                self.write_chunk(TAG_ZSET, key, ci, n, &chunk, zset_encode).ok()?;
                return Some(1);
            }
        }
        let mut all = self.zset_load(key);
        all.push((score, member.to_vec()));
        self.zset_store(key, &all).ok()?;
        Some(1)
    }

    // ---- List ----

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

    // ---- Set（复用 List 编码，读取时构建 HashSet）----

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

    // ---- ZSet（member 去重，读取后按 (score, member) 排序）----

    pub fn zset_load(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let mut items = self.shard_load(TAG_ZSET, key, zset_decode).unwrap_or_default();
        // 编码序不保序（更新 score 会重排）——读时统一排序
        items.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        items
    }

    pub fn zset_store(&self, key: &[u8], items: &[(f64, Vec<u8>)]) -> Result<(), String> {
        if items.is_empty() {
            self.shard_remove(TAG_ZSET, key)
        } else {
            self.shard_store(TAG_ZSET, key, items, zset_encode)
        }
    }

    // ---- plan43 A.15 关键用户操作 helper ----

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
        for tag in [TAG_HASH, TAG_LIST, TAG_SET, TAG_ZSET, TAG_TTL] {
            let _ = self.shard_remove(tag, key);
        }
    }

    /// 把 src user key 的全部分量迁到 dst（src 需存在；dst 旧值被覆盖）。
    /// RENAME/RENAMENX 用。先读再写再删 src。结构键迁移：TAG + src → TAG + dst。
    /// 不支持 copy（Redis RENAME 是 move 语义）。分片感知：整结构读出后
    /// 重写到 dst（分片布局由 shard_store 重算），src 全部分片清除。
    pub fn rename_user_key(&self, src: &[u8], dst: &[u8]) {
        // 写主键
        if let Ok(Some(v)) = self.engine.get(self.ns, src) {
            let _ = self.engine.insert(self.ns, dst, &v);
            let _ = self.engine.remove(self.ns, src);
        }
        // Hash
        let h = self.hash_load(src);
        if !h.is_empty() {
            let _ = self.hash_store(dst, &h);
            let _ = self.shard_remove(TAG_HASH, src);
        }
        // List
        let l = self.list_load(src);
        if !l.is_empty() {
            let _ = self.list_store(dst, &l);
            let _ = self.shard_remove(TAG_LIST, src);
        }
        // Set
        let s = self.set_load(src);
        if !s.is_empty() {
            let _ = self.set_store(dst, &s);
            let _ = self.shard_remove(TAG_SET, src);
        }
        // ZSet
        let z = self.zset_load(src);
        if !z.is_empty() {
            let _ = self.zset_store(dst, &z);
            let _ = self.shard_remove(TAG_ZSET, src);
        }
        // TTL 键：8 字节 BE 毫秒，迁移到 dst
        if let Some(b) = self.load(TAG_TTL, src) {
            let _ = self.store(TAG_TTL, dst, Some(&b));
            let _ = self.store(TAG_TTL, src, None);
        }
    }

    // ---- TTL ----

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

/// 当前毫秒时间戳（Unix epoch）
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip() {
        let map = vec![
            (b"f1".to_vec(), b"v1".to_vec()),
            (b"f2".to_vec(), b"value2".to_vec()),
        ];
        let enc = hash_encode(&map);
        assert_eq!(hash_decode(&enc), Some(map));
    }

    #[test]
    fn list_roundtrip() {
        let items: Vec<Vec<u8>> = (0..100).map(|i| format!("elem{i}").into_bytes()).collect();
        let enc = list_encode(&items);
        assert_eq!(list_decode(&enc), Some(items));
    }

    #[test]
    fn zset_roundtrip_preserves_scores() {
        let items = vec![
            (1.5, b"a".to_vec()),
            (-0.25, b"b".to_vec()),
            (f64::MAX, b"c".to_vec()),
        ];
        let enc = zset_encode(&items);
        assert_eq!(zset_decode(&enc), Some(items));
    }

    #[test]
    fn empty_structures_encode_decode() {
        assert_eq!(hash_decode(&hash_encode(&[])), Some(vec![]));
        assert_eq!(list_decode(&list_encode(&[])), Some(vec![]));
        assert_eq!(zset_decode(&zset_encode(&[])), Some(vec![]));
    }

    #[test]
    fn truncated_buffer_rejected() {
        let enc = hash_encode(&[(b"f".to_vec(), b"v".to_vec())]);
        // 截断后解码失败（不 panic）
        assert_eq!(hash_decode(&enc[..enc.len() - 1]), None);
    }

    #[test]
    fn internal_key_layout() {
        assert_eq!(internal_key(TAG_HASH, b"user:1"), b"\x01user:1");
        assert!(is_reserved_key(b"\x01user"));
        assert!(!is_reserved_key(b"user"));
    }

    // ---- chunk 化（plan47 W2）----

    #[test]
    fn chunk_key_layout() {
        let k = chunk_key(TAG_ZSET, b"lb", 3);
        assert_eq!(k, b"\x04lb\x1f00000003");
        // 分片后缀不触发 reserved 判定（首字节仍是 TAG）
        assert!(is_reserved_key(&k));
    }

    #[test]
    fn hash_chunked_roundtrip_over_threshold() {
        // >CHUNK_SIZE（64）个 field：走分片格式
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..200)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"big", &map).unwrap();
        let loaded = io.hash_load(b"big");
        assert_eq!(loaded.len(), 200);
        assert_eq!(loaded[137], (b"f137".to_vec(), b"v137".to_vec()));

        // 缩容到分片数以内：旧尾片被清，读取正确
        let small: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        io.hash_store(b"big", &small).unwrap();
        assert_eq!(io.hash_load(b"big").len(), 10);
    }

    #[test]
    fn hash_small_stays_single_key() {
        // ≤CHUNK_SIZE：旧单键格式（无 chunk_count 头）
        let map = vec![(b"f".to_vec(), b"v".to_vec())];
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"small", &map).unwrap();
        // 直接读内部键验证格式：无 4 字节头
        let raw = io.load(TAG_HASH, b"small").unwrap();
        assert_eq!(hash_decode(&raw), Some(map));
    }

    #[test]
    fn zset_chunked_roundtrip_over_threshold() {
        let items: Vec<(f64, Vec<u8>)> = (0..150)
            .map(|i| (i as f64 * 0.5, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.zset_store(b"z", &items).unwrap();
        let loaded = io.zset_load(b"z");
        assert_eq!(loaded.len(), 150);
        assert!((loaded[100].0 - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn list_chunked_roundtrip_over_threshold() {
        let items: Vec<Vec<u8>> = (0..130).map(|i| format!("e{i}").into_bytes()).collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.list_store(b"l", &items).unwrap();
        assert_eq!(io.list_load(b"l").len(), 130);

        // 删除：分片全清
        io.list_store(b"l", &[]).unwrap();
        assert!(io.list_load(b"l").is_empty());
        assert!(!io.exists(TAG_LIST, b"l"));
    }

    #[test]
    fn chunked_delete_clears_all_shards() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| (format!("f{i}").into_bytes(), b"v".to_vec()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"h", &map).unwrap();
        // 100 个 field = 2 个分片，chunk 1 应存在
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_some());

        io.delete_user_key(b"h");
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_none());
        assert!(io.hash_load(b"h").is_empty());
    }

    #[test]
    fn chunked_rename_moves_all_shards() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"src", &map).unwrap();
        io.rename_user_key(b"src", b"dst");
        assert_eq!(io.hash_load(b"dst").len(), 100);
        assert!(io.hash_load(b"src").is_empty());
        // src 的尾部分片已被清
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"src", 1)).unwrap().is_none());
    }

    // ---- 增量接口（hash_set_field / zset_add_member）----

    #[test]
    fn hash_set_field_incremental_cross_chunk() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..200)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.hash_store(b"h", &map).unwrap();

        // 更新 chunk 2 中的 field（跨 chunk 命中）
        assert_eq!(io.hash_set_field(b"h", b"f130", b"NEW"), Some(0));
        let loaded = io.hash_load(b"h");
        assert_eq!(loaded.len(), 200);
        assert_eq!(
            loaded.iter().find(|(f, _)| f == b"f130").map(|(_, v)| v.as_slice()),
            Some(b"NEW" as &[u8])
        );

        // 追加新 field（末 chunk 未满）
        assert_eq!(io.hash_set_field(b"h", b"fNEW", b"x"), Some(1));
        assert_eq!(io.hash_load(b"h").len(), 201);
    }

    #[test]
    fn hash_set_field_new_hash_and_overflow() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // 新 hash：单次 set 即建键
        assert_eq!(io.hash_set_field(b"fresh", b"a", b"1"), Some(1));
        assert_eq!(io.hash_load(b"fresh").len(), 1);

        // 撑满整数个 chunk 后再追加（触发"全部 chunk 已满"的整写扩容分支）
        for i in 0..(CHUNK_SIZE * 2) {
            let f = format!("f{i}").into_bytes();
            assert_eq!(io.hash_set_field(b"grow", &f, b"v"), Some(1));
        }
        assert_eq!(io.hash_load(b"grow").len(), CHUNK_SIZE * 2);
        // 第 129 个：此时末 chunk 已满 → 整写重排路径
        assert_eq!(io.hash_set_field(b"grow", b"overflow", b"v"), Some(1));
        assert_eq!(io.hash_load(b"grow").len(), CHUNK_SIZE * 2 + 1);
    }

    #[test]
    fn zset_add_member_incremental() {
        let items: Vec<(f64, Vec<u8>)> = (0..100)
            .map(|i| (i as f64, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zset_store(b"z", &items).unwrap();

        // 更新既有 member 的 score
        assert_eq!(io.zset_add_member(b"z", 999.0, b"m50"), Some(0));
        let loaded = io.zset_load(b"z");
        let hit = loaded.iter().find(|(_, m)| m == b"m50").map(|(s, _)| *s);
        assert_eq!(hit, Some(999.0));

        // 追加新 member
        assert_eq!(io.zset_add_member(b"z", 1.5, b"mNEW"), Some(1));
        assert_eq!(io.zset_load(b"z").len(), 101);
    }

    #[test]
    fn hash_del_fields_incremental_cross_chunk() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..200)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.hash_store(b"h", &map).unwrap();

        // 删 chunk 1 与 chunk 2 各一个 field
        let del: Vec<Vec<u8>> = vec![b"f10".to_vec(), b"f150".to_vec()];
        assert_eq!(io.hash_del_fields(b"h", &del), Some(2));
        assert_eq!(io.hash_load(b"h").len(), 198);

        // 不存在的 field：0，无写放大
        let none: Vec<Vec<u8>> = vec![b"nope".to_vec()];
        assert_eq!(io.hash_del_fields(b"h", &none), Some(0));

        // 删到全空：键消失
        let all: Vec<Vec<u8>> = (0..200)
            .filter(|i| *i != 10 && *i != 150)
            .map(|i| format!("f{i}").into_bytes())
            .collect();
        assert_eq!(io.hash_del_fields(b"h", &all), Some(198));
        assert!(io.hash_load(b"h").is_empty());
        assert!(!io.exists(TAG_HASH, b"h"));
        // 尾片全清
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_none());
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 2)).unwrap().is_none());
    }

    #[test]
    fn zset_remove_members_incremental() {
        let items: Vec<(f64, Vec<u8>)> = (0..150)
            .map(|i| (i as f64, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zset_store(b"z", &items).unwrap();

        let del: Vec<Vec<u8>> = vec![b"m0".to_vec(), b"m100".to_vec(), b"m149".to_vec()];
        assert_eq!(io.zset_remove_members(b"z", &del), Some(3));
        assert_eq!(io.zset_load(b"z").len(), 147);

        // 删空
        let rest: Vec<Vec<u8>> = (1..149)
            .filter(|i| *i != 100)
            .map(|i| format!("m{i}").into_bytes())
            .collect();
        assert_eq!(io.zset_remove_members(b"z", &rest), Some(147));
        assert!(io.zset_load(b"z").is_empty());
        assert!(!io.exists(TAG_ZSET, b"z"));
    }

    #[test]
    fn hash_setnx_and_incr_incremental() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| (format!("f{i}").into_bytes(), b"0".to_vec()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.hash_store(b"h", &map).unwrap();

        // HSETNX：既有 field 拒绝
        assert_eq!(io.hash_setnx_field(b"h", b"f50", b"X"), Some(0));
        assert_eq!(
            io.hash_load(b"h").iter().find(|(f, _)| f == b"f50").map(|(_, v)| v.as_slice()),
            Some(b"0" as &[u8])
        );
        // HSETNX：新 field 追加
        assert_eq!(io.hash_setnx_field(b"h", b"fNEW", b"Y"), Some(1));
        assert_eq!(io.hash_load(b"h").len(), 101);

        // HINCRBY：跨 chunk 命中（f70 在 chunk 1）
        assert_eq!(io.hash_incr_field(b"h", b"f70", 5), Some(Ok(5)));
        assert_eq!(io.hash_incr_field(b"h", b"f70", -2), Some(Ok(3)));
        // HINCRBY：新 field
        assert_eq!(io.hash_incr_field(b"h", b"ctr", 100), Some(Ok(100)));
        // HINCRBY：非整数值拒绝
        io.hash_set_field(b"h", b"str", b"abc").unwrap();
        assert_eq!(
            io.hash_incr_field(b"h", b"str", 1),
            Some(Err("hash value is not an integer".into()))
        );
    }

    #[test]
    fn zset_incr_member_incremental() {
        let items: Vec<(f64, Vec<u8>)> = (0..100)
            .map(|i| (i as f64, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zset_store(b"z", &items).unwrap();

        // 跨 chunk 命中：m80 在 chunk 1
        assert_eq!(io.zset_incr_member(b"z", 0.5, b"m80"), Some(Ok(80.5)));
        let hit = io.zset_load(b"z").iter().find(|(_, m)| m == b"m80").map(|(s, _)| *s);
        assert_eq!(hit, Some(80.5));
        // 新 member
        assert_eq!(io.zset_incr_member(b"z", 7.0, b"mNEW"), Some(Ok(7.0)));
        assert_eq!(io.zset_load(b"z").len(), 101);
        // NaN 拒绝（inf + -inf）
        io.zset_add_member(b"z", f64::INFINITY, b"inf").unwrap();
        assert_eq!(
            io.zset_incr_member(b"z", f64::NEG_INFINITY, b"inf"),
            Some(Err("increment would produce NaN".into()))
        );
    }
}
