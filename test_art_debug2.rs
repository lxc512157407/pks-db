use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
enum ArtNode {
    #[default]
    Empty,
    Leaf { key: i64, value: usize },
    Inner {
        children: BTreeMap<u8, Arc<ArtNode>>,
    },
}

impl ArtNode {
    fn new() -> Self {
        ArtNode::Empty
    }

    fn insert(&mut self, key: i64, value: usize, depth: usize) {
        println!("  insert: key={}, depth={}, node={:?}", key, depth, match self {
            ArtNode::Empty => "Empty",
            ArtNode::Leaf { .. } => "Leaf",
            ArtNode::Inner { .. } => "Inner",
        });
        if depth >= 8 {
            println!("  !!! DEPTH OVERFLOW: key={}, depth={}", key, depth);
            if let ArtNode::Leaf { key: leaf_key, value: leaf_value } = self {
                if *leaf_key == key {
                    *leaf_value = value;
                    return;
                }
            }
            panic!("depth overflow");
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => {
                *self = ArtNode::Leaf { key, value };
            }
            ArtNode::Leaf { key: leaf_key, value: leaf_value } => {
                if *leaf_key == key {
                    *leaf_value = value;
                    return;
                }
                println!("  Leaf split: old_key={}, new_key={}, depth={}", leaf_key, key, depth);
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
                println!("  Inner: byte={} (0x{:02x}), depth={}", byte, byte, depth);
                if let Some(child) = children.get_mut(&byte) {
                    println!("  Inner: child exists, recurse depth+1={}", depth + 1);
                    Arc::make_mut(child).insert(key, value, depth + 1);
                } else {
                    println!("  Inner: no child, insert Leaf");
                    children.insert(byte, Arc::new(ArtNode::Leaf { key, value }));
                }
            }
        }
    }

    fn lookup(&self, key: i64, depth: usize) -> Option<usize> {
        if depth >= 8 {
            return match self {
                ArtNode::Leaf { key: lk, value } if *lk == key => Some(*value),
                _ => None,
            };
        }
        let key_bytes = key.to_be_bytes();
        match self {
            ArtNode::Empty => None,
            ArtNode::Leaf { key: leaf_key, value } => {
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

fn main() {
    println!("=== Test 1: key=100, key=200, key=300 ===");
    let mut art = ArtNode::new();
    println!("Insert 100:");
    art.insert(100, 1, 0);
    println!("Insert 200:");
    art.insert(200, 2, 0);
    println!("Insert 300:");
    art.insert(300, 3, 0);
    
    println!("\nLookup 100: {:?}", art.lookup(100, 0));
    println!("Lookup 200: {:?}", art.lookup(200, 0));
    println!("Lookup 300: {:?}", art.lookup(300, 0));
    println!("Lookup 400: {:?}", art.lookup(400, 0));
    
    println!("\n=== Test 2: 0x0001_0000, 0x0001_0001, 0x0002_0000 ===");
    let mut art2 = ArtNode::new();
    art2.insert(0x0001_0000i64, 10, 0);
    art2.insert(0x0001_0001i64, 20, 0);
    art2.insert(0x0002_0000i64, 30, 0);
    println!("Lookup 0x0001_0000: {:?}", art2.lookup(0x0001_0000i64, 0));
    println!("Lookup 0x0001_0001: {:?}", art2.lookup(0x0001_0001i64, 0));
    println!("Lookup 0x0002_0000: {:?}", art2.lookup(0x0002_0000i64, 0));
}
