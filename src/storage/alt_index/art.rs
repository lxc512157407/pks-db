//! ART (Adaptive Radix Tree) — 自适应基数树
//!
//! 简化实现，用于 ALT-Index 的下层精确映射。
//!
//! 实现成熟度: [Partial]

use std::collections::BTreeMap;
use std::sync::Arc;

/// ART 节点
///
/// `#[doc(hidden)] pub`：铁律 17 方案 2 —— ArtNode 是 ALT-Index 的内部数据结构，
/// 不应出现在 rustdoc 公开文档中；但集成测试需要直接构造与断言其行为，
/// public API（AltIndex）不足以覆盖 ART 的 Inner 分裂/Leaf 冲突等内部路径，
/// 因此放宽可见性以满足 tests/alt_index_art_tests.rs 的隔离测试需求。
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub enum ArtNode {
    /// 空节点
    #[default]
    Empty,
    /// 叶子节点
    Leaf { key: i64, value: usize },
    /// 内部节点
    Inner {
        children: BTreeMap<u8, Arc<ArtNode>>,
    },
}

impl ArtNode {
    /// 创建空节点
    pub fn new() -> Self {
        ArtNode::Empty
    }

    /// 插入键值对
    pub fn insert(&mut self, key: i64, value: usize, depth: usize) {
        debug_assert!(depth < 8, "ART depth 不应超过 8（i64 只有 8 字节）");
        if depth >= 8 {
            // 防御：不变式违反。更新同 key 的 Leaf，否则 panic 避免静默丢数据。
            if let ArtNode::Leaf {
                key: leaf_key,
                value: leaf_value,
            } = self
            {
                if *leaf_key == key {
                    *leaf_value = value;
                    return;
                }
            }
            panic!(
                "ART depth overflow: key {} at depth 8 (invariant violated, i64 has only 8 bytes)",
                key
            );
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => {
                *self = ArtNode::Leaf { key, value };
            }
            ArtNode::Leaf {
                key: leaf_key,
                value: leaf_value,
            } => {
                if *leaf_key == key {
                    *leaf_value = value;
                    return;
                }
                let old_key = *leaf_key;
                let old_value = *leaf_value;
                let mut inner = ArtNode::Inner {
                    children: BTreeMap::new(),
                };
                inner.insert(old_key, old_value, depth);
                inner.insert(key, value, depth);
                *self = inner;
            }
            ArtNode::Inner { children } => {
                let byte = key_bytes[depth];
                if let Some(child) = children.get_mut(&byte) {
                    Arc::make_mut(child).insert(key, value, depth + 1);
                } else {
                    children.insert(byte, Arc::new(ArtNode::Leaf { key, value }));
                }
            }
        }
    }

    /// 查找键对应的值
    pub fn lookup(&self, key: i64, depth: usize) -> Option<usize> {
        debug_assert!(depth < 8, "ART depth 不应超过 8（i64 只有 8 字节）");
        if depth >= 8 {
            return match self {
                ArtNode::Leaf { key: lk, value } if *lk == key => Some(*value),
                _ => None,
            };
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => None,
            ArtNode::Leaf {
                key: leaf_key,
                value,
            } => {
                if *leaf_key == key {
                    Some(*value)
                } else {
                    None
                }
            }
            ArtNode::Inner { children } => {
                let byte = key_bytes[depth];
                children.get(&byte)?.lookup(key, depth + 1)
            }
        }
    }
}
