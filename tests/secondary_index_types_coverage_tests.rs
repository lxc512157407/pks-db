//! storage/secondary_index/types.rs 覆盖率驱动测试
//!
//! 测试目标：RecordPtr 类型别名（u64，region_id 高 16 位 + offset 低 48 位）
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::secondary_index::RecordPtr;

/// RecordPtr 就是 u64
#[test]
fn record_ptr_is_u64() {
    let r: RecordPtr = 42;
    let u: u64 = r;
    assert_eq!(u, 42);
}

/// 编码：region_id (高 16 位) + offset (低 48 位)
#[test]
fn record_ptr_encode_decode() {
    let region_id: u64 = 0x1234;
    let offset: u64 = 0x0000_5678_9ABC;
    let ptr: RecordPtr = (region_id << 48) | offset;

    // 解码
    let decoded_region = ptr >> 48;
    let decoded_offset = ptr & 0x0000_FFFF_FFFF_FFFF;
    assert_eq!(decoded_region, region_id);
    assert_eq!(decoded_offset, offset);
}

/// 边界：region_id = 0xFFFF (max u16)
#[test]
fn record_ptr_max_region_id() {
    let region_id: u64 = 0xFFFF;
    let offset: u64 = 0;
    let ptr: RecordPtr = (region_id << 48) | offset;
    assert_eq!(ptr >> 48, region_id);
}

/// 边界：offset = 0xFFFF_FFFF_FFFF (max 48-bit)
#[test]
fn record_ptr_max_offset() {
    let region_id: u64 = 0;
    let offset: u64 = 0xFFFF_FFFF_FFFF;
    let ptr: RecordPtr = (region_id << 48) | offset;
    assert_eq!(ptr & 0x0000_FFFF_FFFF_FFFF, offset);
}

/// 边界：全零
#[test]
fn record_ptr_zero() {
    let ptr: RecordPtr = 0;
    assert_eq!(ptr >> 48, 0);
    assert_eq!(ptr & 0x0000_FFFF_FFFF_FFFF, 0);
}

/// 边界：全 1（u64::MAX）
#[test]
fn record_ptr_max() {
    let ptr: RecordPtr = u64::MAX;
    assert_eq!(ptr >> 48, 0xFFFF); // region_id = 全 16 位
    assert_eq!(ptr & 0x0000_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF);
}

/// region_id 和 offset 不互相污染
#[test]
fn record_ptr_no_cross_contamination() {
    let ptr: RecordPtr = (0xABCD << 48) | 0x1234_5678_9ABC;
    // region_id 不影响低 48 位
    assert_eq!(ptr & 0x0000_FFFF_FFFF_FFFF, 0x1234_5678_9ABC);
    // offset 不影响高 16 位
    assert_eq!(ptr >> 48, 0xABCD);
}
