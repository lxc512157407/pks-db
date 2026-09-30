//! r26_idx_guards_tests（自 pax_stream.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

/// 守卫四连 + 最小合法 v1 头（307-343）。
#[test]
fn r26_read_pax_idx_guards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.pax.idx");

    // 文件不存在 → Ok(None)（惰性扫描方自行顺序解析）
    assert!(read_pax_idx(&path).unwrap().is_none());

    // 魔数非法 → Err
    std::fs::write(&path, b"XXXX____XYZX").unwrap();
    let e = read_pax_idx(&path).expect_err("坏魔数应拒");
    assert!(e.to_string().contains("invalid magic") || e.to_string().contains("非法魔数"), "实际: {e}");

    // 版本不支持 → Err
    let mut b = b"PXI1".to_vec();
    b.extend_from_slice(&99u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, &b).unwrap();
    let e = read_pax_idx(&path).expect_err("坏版本应拒");
    assert!(e.to_string().contains("unsupported version"), "实际: {e}");

    // 条目数与文件长度不符 → Err
    let mut b = b"PXI1".to_vec();
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&999u32.to_le_bytes());
    std::fs::write(&path, &b).unwrap();
    let e = read_pax_idx(&path).expect_err("长度失配应拒");
    assert!(e.to_string().contains("entry count mismatches") || e.to_string().contains("条目数与文件长度不符"), "实际: {e}");

    // 最小合法 v1 头（零条目）→ Ok(Some(空))
    let mut b = b"PXI1".to_vec();
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, &b).unwrap();
    assert!(read_pax_idx(&path).unwrap().expect("Some").is_empty());
}

/// 手工构造 v2 统计节（mode 1 全量档）：头 12 + 条目 28 + PXS 头 12 +
/// 块×列 (has+null+distinct+tail_len)。
fn craft_v2_idx(mode: u8, has: u8) -> Vec<u8> {
    let mut b = b"PXI1".to_vec();
    b.extend_from_slice(&2u32.to_le_bytes()); // version 2
    b.extend_from_slice(&1u32.to_le_bytes()); // count 1
    b.extend_from_slice(&0u64.to_le_bytes()); // offset
    b.extend_from_slice(&3u32.to_le_bytes()); // row_count
    b.extend_from_slice(&1i64.to_le_bytes()); // key_min
    b.extend_from_slice(&9i64.to_le_bytes()); // key_max
    b.extend_from_slice(&PXS_MAGIC.to_le_bytes());
    b.push(mode);
    b.extend_from_slice(&[0u8; 3]); // 保留
    b.extend_from_slice(&1u32.to_le_bytes()); // num_columns
    b.push(has);
    if has == 1 {
        b.extend_from_slice(&2u64.to_le_bytes()); // null_count
        b.extend_from_slice(&5u64.to_le_bytes()); // distinct_count
        b.extend_from_slice(&0u32.to_le_bytes()); // cv tail_len（mode 1）
    } else if mode == 2 {
        b.extend_from_slice(&[0u8; 16]); // 精简档 has=0 占位
    }
    b
}

/// mode 1 全量档解析：null/distinct 聚合 + blocks_with_stats 记账。
#[test]
fn r27_idx_stats_mode1_parse() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.pax.idx");
    std::fs::write(&path, craft_v2_idx(1, 1)).unwrap();
    let stats = read_pax_idx_stats(&path, 1, 1)
        .expect("解析应成功")
        .expect("统计节应存在");
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].null_count, 2);
    assert_eq!(stats[0].distinct_sum, 5);
    assert_eq!(stats[0].blocks_with_stats, 1);
}

/// mode 2 精简档（has=0 16B 占位）+ 七类降级守卫全 → Ok(None)。
#[test]
fn r27_idx_stats_mode2_and_degrade_guards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.pax.idx");

    // mode 2：has=0 → 占位跳过，无统计记账
    std::fs::write(&path, craft_v2_idx(2, 0)).unwrap();
    let stats = read_pax_idx_stats(&path, 1, 1)
        .unwrap()
        .expect("mode2 应解析");
    assert_eq!(stats[0].blocks_with_stats, 0);

    // v1（无统计节）→ None
    let mut b = b"PXI1".to_vec();
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, &b).unwrap();
    assert!(read_pax_idx_stats(&path, 0, 1).unwrap().is_none());

    // count 与 num_blocks 不符 → None
    std::fs::write(&path, craft_v2_idx(1, 1)).unwrap();
    assert!(read_pax_idx_stats(&path, 2, 1).unwrap().is_none());

    // 统计节头放不下（截断）→ None
    let full = craft_v2_idx(1, 1);
    std::fs::write(&path, &full[..full.len() - 8]).unwrap();
    assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

    // PXS magic 错 → None
    let mut b = craft_v2_idx(1, 1);
    let magic_off = 12 + 28;
    b[magic_off..magic_off + 4].copy_from_slice(&0x41585331u32.to_le_bytes());
    std::fs::write(&path, &b).unwrap();
    assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

    // num_columns 与 schema 不符 → None
    let mut b2 = craft_v2_idx(1, 1);
    let ncols_off = magic_off + 8;
    b2[ncols_off..ncols_off + 4].copy_from_slice(&7u32.to_le_bytes());
    std::fs::write(&path, &b2).unwrap();
    assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

    // mode 非法（3）→ None
    let mut b3 = craft_v2_idx(3, 0);
    b3[12 + 28 + 4] = 3;
    std::fs::write(&path, &b3).unwrap();
    assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

    // has=1 但 16B 统计截断 → None
    let mut b4 = craft_v2_idx(1, 1);
    b4.truncate(b4.len() - 12);
    std::fs::write(&path, &b4).unwrap();
    assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());
}
