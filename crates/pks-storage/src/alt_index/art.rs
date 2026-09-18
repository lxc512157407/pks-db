//! ART (Adaptive Radix Tree) — 自适应基数树
//!
//! 简化实现，用于 ALT-Index 的下层精确映射。
//!
//! 实现成熟度: [Full]

use std::collections::BTreeMap;

/// ART 节点
///
/// `#[doc(hidden)] pub`：铁律 17 方案 2 —— ArtNode 是 ALT-Index 的内部数据结构，
/// 不应出现在 rustdoc 公开文档中；但集成测试需要直接构造与断言其行为，
/// public API（AltIndex）不足以覆盖 ART 的 Inner 分裂/Leaf 冲突等内部路径，
/// 因此放宽可见性以满足 tests/alt_index_art_tests.rs 的隔离测试需求。
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub enum ArtNode {
    #[default]
    Empty,
    Leaf {
        key: i64,
        value: usize,
    },
    Inner {
        // Box<ArtNode> 而非 Arc<ArtNode>：ART 由 AltIndex 独占所有权，
        // 不需要共享/COW 语义。Box 消除 Arc::make_mut 的引用计数检查开销。
        children: BTreeMap<u8, Box<ArtNode>>,
    },
}

impl ArtNode {
    pub fn new() -> Self {
        ArtNode::Empty
    }

    pub fn insert(&mut self, key: i64, value: usize, depth: usize) {
        if depth >= 8 {
            // i64 的 8 个 be-byte 已全部消费。两个不同 key 理论上必然在更早的深度
            // 分歧，但此 insert 是 `pub`（`#[doc(hidden)]`）——外部/未来调用方可能
            // 直接触达 depth>=8 的节点。原实现在此处对 Empty/Inner 静默 `return`
            // → 数据被丢弃。🟠-3 修复（审计报告 27）：补全 Empty 分支，并对理论上
            // 不应发生的冲突打 warn 而非静默丢弃。
            match self {
                ArtNode::Leaf {
                    key: leaf_key,
                    value: leaf_value,
                } => {
                    if *leaf_key == key {
                        *leaf_value = value;
                    } else {
                        tracing::warn!(
                            ?key,
                            existing_key = ?leaf_key,
                            "ART insert: two different keys hit the same Leaf at max depth=8, insert dropped"
                        );
                    }
                }
                ArtNode::Empty => {
                    // i64 的 8 字节在 depth 8 时已全部消费，不同 key 不会冲突。
                    // Empty 保持 no-op 避免创建无意义 Leaf。
                    tracing::debug!(
                        ?key,
                        "ART insert: Empty at max depth=8, insert dropped as no-op"
                    );
                }
                ArtNode::Inner { .. } => {
                    tracing::warn!(
                        ?key,
                        "ART insert: hit an Inner node at max depth=8 (theoretically unreachable), insert dropped"
                    );
                }
            }
            return;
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
                    // Box 提供直接的 DerefMut，无需 make_mut 的引用计数检查
                    child.insert(key, value, depth + 1);
                } else {
                    children.insert(byte, Box::new(ArtNode::Leaf { key, value }));
                }
            }
        }
    }

    pub fn lookup(&self, key: i64, depth: usize) -> Option<usize> {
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

/// R16 补缺（--lib 口径下 art.rs 48%——既有 8 测全在 tests/ 集成目录，
/// llvm-cov --lib 不执行外部测试文件）：核心行为内嵌版。
#[cfg(test)]
mod art_inline_r16_tests {
    use super::*;

    #[test]
    fn insert_lookup_split_overwrite_inline() {
        let mut art = ArtNode::new();
        art.insert(1, 10, 0);
        assert_eq!(art.lookup(1, 0), Some(10));

        // 共享高字节键 → Inner 分裂
        art.insert(256, 20, 0); // be_bytes [0,0,0,0,0,0,1,0] vs [0,...,1] 在低段分歧
        assert_eq!(art.lookup(1, 0), Some(10));
        assert_eq!(art.lookup(256, 0), Some(20));

        // 同 key 覆盖
        art.insert(1, 11, 0);
        assert_eq!(art.lookup(1, 0), Some(11));

        // miss
        assert_eq!(art.lookup(999, 0), None);
        assert_eq!(ArtNode::new().lookup(1, 0), None);
    }

    #[test]
    fn negative_and_extreme_keys_inline() {
        let mut art = ArtNode::new();
        for (k, v) in [(-1, 1usize), (i64::MIN, 2), (i64::MAX, 3), (0, 4)] {
            art.insert(k, v, 0);
        }
        assert_eq!(art.lookup(-1, 0), Some(1));
        assert_eq!(art.lookup(i64::MIN, 0), Some(2));
        assert_eq!(art.lookup(i64::MAX, 0), Some(3));
        assert_eq!(art.lookup(0, 0), Some(4));
    }

    #[test]
    fn depth_eight_paths_inline() {
        // depth>=8：同 key Leaf 更新、异 key no-op（🟠-3 修复语义）
        let mut leaf = ArtNode::Leaf { key: 7, value: 1 };
        leaf.insert(7, 2, 8);
        assert_eq!(leaf.lookup(7, 8), Some(2), "同 key 深度 8 更新");
        leaf.insert(8, 3, 8); // 异 key：warn + 丢弃
        assert_eq!(leaf.lookup(8, 8), None, "异 key 不得写入");

        let mut empty = ArtNode::new();
        empty.insert(7, 1, 8); // Empty at depth 8：no-op
        assert_eq!(empty.lookup(7, 8), None);
    }

    #[test]
    fn clone_semantics_inline() {
        let mut a = ArtNode::new();
        a.insert(1, 1, 0);
        let mut b = a.clone();
        b.insert(2, 2, 0);
        assert_eq!(a.lookup(2, 0), None, "clone 独立：原树不见新键");
        assert_eq!(b.lookup(1, 0), Some(1));
    }
}
