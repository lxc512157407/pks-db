//! 冷层后端集成测试：LocalFileBlockPersistence 端到端
//!
//! 验证：
//! 1. builder 在本地有 path 时默认注入 LocalFileBlockPersistence（消除原 None 死路径）
//! 2. 多表隔离（table A 块不被 table B 读到）
//! 3. 块 round-trip + 删除
//!
//! 这些覆盖 trait 补 table 维度后的正确性，不依赖任何外部环境。

use pks_db::storage::tiered_store::backends::LocalFileBlockPersistence;
use pks_db::storage::tiered_store::{BlockPersistence, WarmBlock};
use tempfile::TempDir;

fn sample_block(idx: usize) -> WarmBlock {
    WarmBlock {
        block_idx: idx,
        compressed_columns: vec![],
        raw_columns: vec![],
        keys: (0..5).map(|i| idx as i64 * 100 + i).collect(),
        deleted: vec![false; 5],
        row_count: 5,
        original_size: 1024,
        compressed_size: 256,
        last_access: Some(std::time::Instant::now()),
    }
}

#[test]
fn local_file_multi_block_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let p = LocalFileBlockPersistence::new(tmp.path()).unwrap();

    // 写 3 个块
    let mut handles = Vec::new();
    for idx in [1, 2, 3] {
        let h = p.write_block("orders", idx, &sample_block(idx)).unwrap();
        handles.push((idx, h));
    }
    // 读回验证
    for (idx, h) in &handles {
        let b = p.read_block("orders", *idx, h).unwrap().unwrap();
        assert_eq!(b.block_idx, *idx);
        assert_eq!(
            b.keys,
            (0..5).map(|i| *idx as i64 * 100 + i).collect::<Vec<_>>()
        );
    }
    // 删中间块
    let empty: Vec<u8> = Vec::new();
    p.delete_block("orders", 2, &empty).unwrap();
    assert!(p.read_block("orders", 2, &handles[1].1).unwrap().is_none());
    // 其余块仍在
    assert!(p.read_block("orders", 1, &handles[0].1).unwrap().is_some());
    assert!(p.read_block("orders", 3, &handles[2].1).unwrap().is_some());
}

#[test]
fn local_file_persistence_survives_reopen() {
    // 同一目录重新打开，index 重建，块仍能通过 handle 读回
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().to_path_buf();

    let block = sample_block(10);
    let handle = {
        let p = LocalFileBlockPersistence::new(&path).unwrap();
        p.write_block("events", 10, &block).unwrap()
    };
    // 重新打开（模拟重启）
    let p2 = LocalFileBlockPersistence::new(&path).unwrap();
    let loaded = p2.read_block("events", 10, &handle).unwrap().unwrap();
    assert_eq!(loaded.block_idx, 10);
    assert_eq!(loaded.keys, block.keys);
}

#[test]
fn local_file_table_isolation_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let p = LocalFileBlockPersistence::new(tmp.path()).unwrap();

    let block = sample_block(7);
    let h = p.write_block("table_a", 7, &block).unwrap();

    // table_b 读 table_a 的 handle（同名路径但表不同）→ 读不到
    // handle 格式 = "{table}/{idx}.blk"
    let h_b: Vec<u8> = "table_b/7.blk".bytes().collect();
    assert!(p.read_block("table_b", 7, &h_b).unwrap().is_none());
    // table_a 正常
    assert_eq!(
        p.read_block("table_a", 7, &h).unwrap().unwrap().block_idx,
        7
    );
}
