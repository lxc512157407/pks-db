/// ART (Adaptive Radix Tree) — 自适应基数树
///
/// 简化实现，用于 ALT-Index 的下层精确映射。

use std::collections::BTreeMap;

/// ART 节点
#[derive(Debug, Clone)]
pub(crate) enum ArtNode {
    /// 空节点
    Empty,
    /// 叶子节点
    Leaf { key: i64, value: usize },
    /// 内部节点
    Inner {
        children: BTreeMap<u8, Box<ArtNode>>,
    },
}

impl ArtNode {
    /// 创建空节点
    pub fn new() -> Self {
        ArtNode::Empty
    }

    /// 插入键值对
    pub fn insert(&mut self, key: i64, value: usize, depth: usize) {
        if depth >= 8 {
            *self = ArtNode::Leaf { key, value };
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
                inner.insert(old_key, old_value, depth + 1);
                inner.insert(key, value, depth + 1);
                *self = inner;
            }
            ArtNode::Inner { children } => {
                let byte = key_bytes[depth];
                if let Some(child) = children.get_mut(&byte) {
                    child.insert(key, value, depth + 1);
                } else {
                    children.insert(byte, Box::new(ArtNode::Leaf { key, value }));
                }
            }
        }
    }

    /// 查找键对应的值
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_art_insert_lookup() {
        let mut art = ArtNode::new();
        art.insert(100, 1, 0);
        art.insert(200, 2, 0);
        art.insert(300, 3, 0);

        assert_eq!(art.lookup(100, 0), Some(1));
        assert_eq!(art.lookup(200, 0), Some(2));
        assert_eq!(art.lookup(300, 0), Some(3));
        assert_eq!(art.lookup(400, 0), None);
    }

    #[test]
    fn test_art_conflict_keys() {
        let mut art = ArtNode::new();
        art.insert(0x0001_0000i64, 10, 0);
        art.insert(0x0001_0001i64, 20, 0);
        art.insert(0x0002_0000i64, 30, 0);

        assert_eq!(art.lookup(0x0001_0000i64, 0), Some(10));
        assert_eq!(art.lookup(0x0001_0001i64, 0), Some(20));
        assert_eq!(art.lookup(0x0002_0000i64, 0), Some(30));
    }
}
