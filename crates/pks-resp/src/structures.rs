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

use crate::handlers::RESP_NS;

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

/// 结构读写 trait 面向 handlers 收口：读整结构 / 写整结构 / 结构存在性
pub(crate) struct StructureIo<'a> {
    pub engine: &'a PksEngine,
}

impl<'a> StructureIo<'a> {
    pub fn new(engine: &'a PksEngine) -> Self {
        Self { engine }
    }

    /// 读整个结构（不存在 → 空 Vec；解码失败视作不存在——防脏数据 panic）
    pub fn load(&self, tag: u8, key: &[u8]) -> Option<Vec<u8>> {
        self.engine.get(RESP_NS, &internal_key(tag, key)).ok().flatten()
    }

    /// 写整个结构（None = 删除结构键）
    pub fn store(&self, tag: u8, key: &[u8], encoded: Option<&[u8]>) -> Result<(), String> {
        let ik = internal_key(tag, key);
        match encoded {
            Some(v) => self
                .engine
                .insert(RESP_NS, &ik, v)
                .map(|_| ())
                .map_err(|e| format!("store failed: {e:?}")),
            None => {
                self.engine.remove(RESP_NS, &ik).map(|_| ()).map_err(|e| format!("remove failed: {e:?}"))
            }
        }
    }

    pub fn exists(&self, tag: u8, key: &[u8]) -> bool {
        self.load(tag, key).is_some()
    }

    // ---- Hash ----

    pub fn hash_load(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        self.load(TAG_HASH, key).and_then(|b| hash_decode(&b)).unwrap_or_default()
    }

    pub fn hash_store(&self, key: &[u8], map: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        if map.is_empty() {
            // Redis 语义：最后一个 field 删除后 hash 键自动消失
            self.store(TAG_HASH, key, None)
        } else {
            self.store(TAG_HASH, key, Some(&hash_encode(map)))
        }
    }

    // ---- List ----

    pub fn list_load(&self, key: &[u8]) -> Vec<Vec<u8>> {
        self.load(TAG_LIST, key).and_then(|b| list_decode(&b)).unwrap_or_default()
    }

    pub fn list_store(&self, key: &[u8], items: &[Vec<u8>]) -> Result<(), String> {
        if items.is_empty() {
            self.store(TAG_LIST, key, None)
        } else {
            self.store(TAG_LIST, key, Some(&list_encode(items)))
        }
    }

    // ---- Set（复用 List 编码，读取时构建 HashSet）----

    pub fn set_load(&self, key: &[u8]) -> std::collections::HashSet<Vec<u8>> {
        let raw = self.load(TAG_SET, key).and_then(|b| list_decode(&b)).unwrap_or_default();
        raw.into_iter().collect()
    }

    pub fn set_store(&self, key: &[u8], set: &std::collections::HashSet<Vec<u8>>) -> Result<(), String> {
        if set.is_empty() {
            self.store(TAG_SET, key, None)
        } else {
            let items: Vec<Vec<u8>> = set.iter().cloned().collect();
            self.store(TAG_SET, key, Some(&list_encode(&items)))
        }
    }

    // ---- ZSet（member 去重，读取后按 (score, member) 排序）----

    pub fn zset_load(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let mut items = self.load(TAG_ZSET, key).and_then(|b| zset_decode(&b)).unwrap_or_default();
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
            self.store(TAG_ZSET, key, None)
        } else {
            self.store(TAG_ZSET, key, Some(&zset_encode(items)))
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
        let _ = self.engine.remove(RESP_NS, key);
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
}
