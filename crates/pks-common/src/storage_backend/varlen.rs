//! StorageBackend 存储契约 trait（Plan34 S3-b：自 src/storage/pks_backend/mod.rs:430-999 平移）
//!
//! 全库存储后端统一契约（PaxBackend/BitcaskBackend 实现它；executor/
//! distributed/protocol/audit 消费它）。原位 re-export 保持
//! `crate::storage::pks_backend::StorageBackend` 与
//! `crate::storage::StorageBackend` 零改动。
//!
//! 依赖面（下沉时点）：CompactValue/Row/SmallStr（本 crate value 模块）、
//! EntityDef（本 crate entity）、PksResult（本 crate error）——零外部 crate 依赖。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::transaction::Transaction;
use crate::value::{CompactValue, Row, SmallStr};

/// 所有元素的字节拼接到一块连续 `bytes` 内存，由 `offsets` 数组索引。
/// 消除 `Vec<String>` / `Vec<Vec<u8>>` 的逐元素堆分配，提升 cache locality。
///
/// 布局示意（3 个元素 "foo", "hello", "" ）：
/// ```text
/// bytes:  [ f o o h e l l o ]
/// offsets: [ 0, 3, 8, 8 ]   // len = n+1
/// ```
/// 第 i 个元素 = `&bytes[offsets[i]..offsets[i+1]]`
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VarLenBuffer {
    /// 所有元素字节连续拼接
    bytes: Vec<u8>,
    /// offsets[i] = 第 i 个元素的起始偏移；len = n+1，offsets[n] = bytes.len()
    offsets: Vec<u32>,
}

// 审计20 🟠-2 完整修复：derive(Deserialize) 会绕过 from_raw 校验，直接接受任意 offsets。
// 手写 Deserialize 以复用 from_raw 的不变量校验（非空/首0/单调/≤bytes.len()），
// 使磁盘/不可信数据经 serde 反序列化时也受保护（修了一半 → 修全）。
impl<'de> Deserialize<'de> for VarLenBuffer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            bytes: Vec<u8>,
            offsets: Vec<u32>,
        }
        let raw = Raw::deserialize(deserializer)?;
        VarLenBuffer::from_raw(raw.bytes, raw.offsets).ok_or_else(|| {
            serde::de::Error::custom("VarLenBuffer offsets invariant check failed (non-empty/first-0/monotonic/upper-bound)")
        })
    }
}

impl VarLenBuffer {
    /// 创建空 buffer，预分配 n 个元素的 offsets + bytes 空间
    pub fn with_capacity(n: usize) -> Self {
        let mut offsets = Vec::with_capacity(n + 1);
        offsets.push(0);
        Self {
            // B3b: 预分配 bytes（假设平均字符串长度 ~16B，避免多次 grow）
            bytes: Vec::with_capacity(n * 16),
            offsets,
        }
    }

    /// 追加一段字节（move 语义，调用方传 &str 或 &[u8]）
    #[inline]
    pub fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 追加 owned String（move 字节进连续 buffer，String 壳被丢弃）
    #[inline]
    pub fn push_string(&mut self, s: String) {
        self.bytes.extend_from_slice(s.as_bytes());
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 追加 owned Vec<u8>（move 字节进连续 buffer）
    #[inline]
    pub fn push_vec(&mut self, v: Vec<u8>) {
        self.bytes.extend_from_slice(&v);
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 元素个数
    #[inline]
    pub fn len(&self) -> usize {
        // offsets 有 n+1 个元素（含初始 0）
        self.offsets.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 获取第 i 个元素的字节切片
    #[inline]
    pub fn get(&self, i: usize) -> Option<&[u8]> {
        let start = *self.offsets.get(i)? as usize;
        let end = *self.offsets.get(i + 1)? as usize;
        self.bytes.get(start..end)
    }

    /// 获取第 i 个元素作为 &str（Str 列专用，假定 UTF-8）
    #[inline]
    pub fn get_str(&self, i: usize) -> Option<&str> {
        // SAFETY：Str 列的 bytes 全部来自 String/SmallStr，保证 UTF-8
        // 使用 get; from_utf8 做安全检查（极少数混合路径可能写入非 UTF-8）
        self.get(i).and_then(|b| std::str::from_utf8(b).ok())
    }

    /// 迭代所有元素作为 &str
    pub fn iter_str(&self) -> impl Iterator<Item = &str> {
        let bytes = &self.bytes;
        self.offsets
            .windows(2)
            .filter_map(move |w| {
                // windows(2) 恒产 2 元素；get 双保险消除 panic 家族索引
                let start = w.first().copied().unwrap_or(0) as usize;
                let end = w.get(1).copied().unwrap_or(0) as usize;
                bytes.get(start..end)
            })
            .filter_map(|b| std::str::from_utf8(b).ok())
    }

    /// 迭代所有元素作为 &[u8]
    pub fn iter_bytes(&self) -> impl Iterator<Item = &[u8]> {
        let bytes = &self.bytes;
        self.offsets
            .windows(2)
            .filter_map(move |w| {
                // windows(2) 恒产 2 元素；get 双保险消除 panic 家族索引
                let start = w.first().copied().unwrap_or(0) as usize;
                let end = w.get(1).copied().unwrap_or(0) as usize;
                bytes.get(start..end)
            })
    }

    /// 连续字节缓冲区引用（序列化/直读用）
    pub fn raw_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// offsets 数组引用
    pub fn offsets(&self) -> &[u32] {
        &self.offsets
    }

    /// 从已分离的 bytes + offsets 构造（反序列化用）
    ///
    /// 审计20 🟠-2 修复：原直接接受任意 offsets，get/get_str 首次切片 panic。
    /// 现校验：① offsets 非空且首元素 0 ② 单调非递减 ③ 全部 ≤ bytes.len()，失败返回 None。
    pub fn from_raw(bytes: Vec<u8>, offsets: Vec<u32>) -> Option<Self> {
        if offsets.first() != Some(&0) {
            return None;
        }
        let bytes_len = bytes.len() as u32;
        for w in offsets.windows(2) {
            // windows(2) 恒产 2 元素；get 双保险消除 panic 家族索引
            let (a, b) = (w.first().copied().unwrap_or(0), w.get(1).copied().unwrap_or(0));
            if a > b || b > bytes_len {
                return None;
            }
        }
        Some(Self { bytes, offsets })
    }
}

/// 将 HashMap<String, Value> 转换为 CompactValue 数组
pub fn values_to_compact(
    values: &HashMap<String, Value>,
    field_names: &[String],
) -> Vec<CompactValue> {
    field_names
        .iter()
        .map(|name| {
            values
                .get(name)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null)
        })
        .collect()
}

#[cfg(test)]
mod varlen_tests {
    use super::*;

    #[test]
    fn push_get_roundtrip() {
        let mut v = VarLenBuffer::with_capacity(3);
        v.push(b"foo");
        v.push(b"hello");
        v.push(b"");
        assert_eq!(v.len(), 3);
        assert_eq!(v.get(0), Some(&b"foo"[..]));
        assert_eq!(v.get(1), Some(&b"hello"[..]));
        assert_eq!(v.get(2), Some(&b""[..]));
        assert_eq!(v.get(3), None, "越界 None");
    }

    #[test]
    fn string_helpers() {
        let mut v = VarLenBuffer::with_capacity(4);
        v.push_string("alpha".to_string());
        v.push_vec(vec![1u8, 2, 3]);
        assert_eq!(v.get_str(0), Some("alpha"));
        assert_eq!(v.get(1), Some(&[1u8, 2, 3][..]));
        let strs: Vec<&str> = v.iter_str().collect();
        // 非法 UTF-8 元素以空串跳过
        assert_eq!(strs.len(), 2);
        assert_eq!(strs[0], "alpha");
    }

    #[test]
    fn from_raw_invariant_checks() {
        // 合法：首 0 单调上界
        let ok = VarLenBuffer::from_raw(b"ab".to_vec(), vec![0, 1, 2]);
        assert!(ok.is_some());
        // 空 offsets 拒
        assert!(VarLenBuffer::from_raw(b"x".to_vec(), vec![]).is_none());
        // 首非 0 拒
        assert!(VarLenBuffer::from_raw(b"ab".to_vec(), vec![1, 2]).is_none());
        // 非单调拒
        assert!(VarLenBuffer::from_raw(b"ab".to_vec(), vec![0, 2, 1]).is_none());
        // 超上界拒
        assert!(VarLenBuffer::from_raw(b"ab".to_vec(), vec![0, 5]).is_none());
    }

    #[test]
    fn serde_roundtrip_preserves_invariant() {
        let mut v = VarLenBuffer::with_capacity(4);
        v.push_string("x".into());
        v.push_string("yy".into());
        let json = serde_json::to_string(&v).unwrap();
        let back: VarLenBuffer = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v, "serde 往返等值");
    }

    #[test]
    fn serde_rejects_bad_offsets() {
        // 手写 Deserialize 复用 from_raw 校验：畸形 offsets 拒
        let bad = r#"{"bytes":[97,98],"offsets":[1,2]}"#;
        assert!(serde_json::from_str::<VarLenBuffer>(bad).is_err());
    }

    #[test]
    fn raw_accessors_layout() {
        let mut v = VarLenBuffer::with_capacity(4);
        v.push(b"foo");
        v.push(b"hi");
        assert_eq!(v.raw_bytes(), b"foohi");
        assert_eq!(v.offsets(), &[0, 3, 5]);
        assert!(!v.is_empty());
    }
}
