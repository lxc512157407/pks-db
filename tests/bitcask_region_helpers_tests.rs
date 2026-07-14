//! bitcask::region::helpers 纯函数集成测试（铁律 16/17/29）。
//!
//! 补充覆盖 region 辅助函数的边界与不变量（pack/unpack 已有间接覆盖，此处补
//! region_path 边界 + proptest roundtrip + discover_region_ids 真实目录扫描）：
//! - `region_path`：region_id=0 早返回、格式化、u16::MAX、无 file_name 回退
//! - `pack_record_ptr` / `unpack_record_ptr`：roundtrip 不变量
//! - `discover_region_ids`：tempdir 目录扫描（前缀匹配 + 排序去重）
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界）/ C（proptest ≥2）。

use pks_db::storage::bitcask::region::{
    discover_region_ids, pack_record_ptr, region_path, unpack_record_ptr,
};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

// ===== region_path =====

/// region_id=0 返回 base_path 原样（早返回分支）。
#[test]
fn region_path_zero_returns_base_unchanged() {
    // Arrange
    let base = PathBuf::from("/data/pksdb/mydata");

    // Act
    let result = region_path(&base, 0);

    // Assert
    assert_eq!(
        result,
        PathBuf::from("/data/pksdb/mydata"),
        "region_id=0 应原样返回"
    );
}

/// region_id=1 格式化为 r000001.journal。
#[test]
fn region_path_formats_journal_file_name() {
    // Arrange
    let base = PathBuf::from("/data/pksdb/mydata");

    // Act
    let result = region_path(&base, 1);

    // Assert
    assert_eq!(
        result,
        PathBuf::from("/data/pksdb/mydata.r000001.journal"),
        "region_id=1 应格式化为 6 位数字"
    );
}

/// u16::MAX 格式化为 r065535.journal（6 位补零）。
#[test]
fn region_path_max_region_id_formats_six_digits() {
    // Arrange
    let base = PathBuf::from("/data/pksdb/mydata");

    // Act
    let result = region_path(&base, u16::MAX);

    // Assert
    assert_eq!(
        result,
        PathBuf::from("/data/pksdb/mydata.r065535.journal"),
        "u16::MAX 应补零到 6 位"
    );
}

/// base_path 无 file_name 时回退到 "pksdb" 前缀。
#[test]
fn region_path_no_file_name_falls_back_to_pksdb() {
    // Arrange — "/" 无 file_name
    let base = Path::new("/");

    // Act
    let result = region_path(base, 5);

    // Assert
    assert_eq!(
        result,
        PathBuf::from("/pksdb.r000005.journal"),
        "无 file_name 应回退到 pksdb 前缀"
    );
}

// ===== pack / unpack roundtrip =====

/// pack 后 unpack 保持原 region_id 和 offset（offset 在低 48 位内）。
#[test]
fn pack_unpack_roundtrip_preserves_values() {
    // Arrange
    let region_id = 42u16;
    let offset = 0x1234_5678_9ABCu64;

    // Act
    let ptr = pack_record_ptr(region_id, offset);
    let (rid, off) = unpack_record_ptr(ptr);

    // Assert
    assert_eq!(rid, region_id);
    assert_eq!(off, offset);
}

// ===== discover_region_ids（tempdir 真实目录扫描）=====

/// 扫描目录发现 region ID，含 base（id=0）+ 匹配前缀的 journal 文件。
#[test]
fn discover_region_ids_finds_existing_regions() {
    // Arrange
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let base = dir.path().join("mydata");
    std::fs::write(&base, b"x").expect("写入 base 失败");
    std::fs::write(dir.path().join("mydata.r000001.journal"), b"x").expect("写入 r1 失败");
    std::fs::write(dir.path().join("mydata.r000002.journal"), b"x").expect("写入 r2 失败");
    std::fs::write(dir.path().join("other.r000003.journal"), b"x").expect("写入噪声失败");
    std::fs::write(dir.path().join("mydata.txt"), b"x").expect("写入非 journal 失败");

    // Act
    let ids = discover_region_ids(&base).expect("discover 失败");

    // Assert — 应发现 0（base 存在）、1、2，排除前缀不匹配/非 journal
    assert!(ids.contains(&0), "base 存在应发现 id 0");
    assert!(ids.contains(&1), "应发现 r000001");
    assert!(ids.contains(&2), "应发现 r000002");
    assert!(!ids.contains(&3), "other 前缀不匹配应排除");
    // 结果应升序去重
    assert_eq!(ids, {
        let mut s = ids.clone();
        s.sort_unstable();
        s.dedup();
        s
    });
}

/// base 不存在且无 region 文件时返回空列表。
#[test]
fn discover_region_ids_empty_when_base_missing() {
    // Arrange
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let base = dir.path().join("nonexistent");

    // Act
    let ids = discover_region_ids(&base).expect("discover 失败");

    // Assert
    assert!(ids.is_empty(), "base 不存在且无 region 文件应返回空");
}

// ===== proptest 不变量 =====

proptest! {
    /// 不变量：pack→unpack 保持 region_id 和低 47 位 offset（避免高位截断）。
    #[test]
    fn prop_pack_unpack_roundtrip(
        region_id in any::<u16>(),
        offset in 0u64..(1u64 << 47),
    ) {
        let ptr = pack_record_ptr(region_id, offset);
        let (rid, off) = unpack_record_ptr(ptr);
        prop_assert_eq!(rid, region_id, "region_id 应往返一致");
        prop_assert_eq!(off, offset, "offset 应往返一致");
    }

    /// 不变量：region_path 对 region_id>0 总是生成 .rXXXXXX.journal 后缀，且 region_id 可还原。
    #[test]
    fn prop_region_path_embeds_region_id(region_id in 1u16..=u16::MAX) {
        let base = PathBuf::from("/data/db");
        let path = region_path(&base, region_id);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let expected = format!(".r{:06}.journal", region_id);
        prop_assert!(
            name.ends_with(&expected),
            "文件名应以 {} 结尾，实际: {}",
            expected,
            name
        );
    }
}
