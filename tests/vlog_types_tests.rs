//! bitcask::vlog::types 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/bitcask/vlog/types.rs`
//!   - `VLogRef::encode(&self) -> [u8; 10]`（小端布局）
//!   - `VLogRef::decode(buf) -> Option<Self>`（短缓冲返回 None）
//!   - 常量 `VLOG_REF_SIZE` / `SEPARATION_THRESHOLD`
//!
//! 维度：往返恒等 / 小端字节布局精确断言 / 短缓冲错误路径 / 边界值(0/max) / 超长缓冲忽略尾部 / proptest 不变量。
//! 对标铁律 1（二进制优先）+ 铁律 16/17。

use proptest::prelude::*;

use pks_db::storage::bitcask::vlog::{SEPARATION_THRESHOLD, VLOG_REF_SIZE, VLogRef};

// ════════════════════════════════════════════════════════════════
// 常量
// ════════════════════════════════════════════════════════════════

/// VLOG_REF_SIZE = segment_id(2) + offset(4) + value_len(4) = 10
#[test]
fn vlog_ref_size_is_ten_bytes() {
    assert_eq!(VLOG_REF_SIZE, 10);
}

/// 大 value 分离阈值 = 4KB
#[test]
fn separation_threshold_is_four_kb() {
    assert_eq!(SEPARATION_THRESHOLD, 4096);
}

// ════════════════════════════════════════════════════════════════
// encode —— 长度与小端字节布局
// ════════════════════════════════════════════════════════════════

/// encode 恒产生 VLOG_REF_SIZE 字节
#[test]
fn encode_produces_exact_ref_size_bytes() {
    let v = VLogRef {
        segment_id: 1,
        offset: 2,
        value_len: 3,
    };

    assert_eq!(v.encode().len(), VLOG_REF_SIZE);
}

/// encode 采用小端布局：逐字节精确断言
#[test]
fn encode_uses_little_endian_byte_layout() {
    let v = VLogRef {
        segment_id: 0x0102,
        offset: 0x0304_0506,
        value_len: 0x0708_090a,
    };

    let buf = v.encode();

    // segment_id 小端：0x02, 0x01
    assert_eq!(buf[0..2], [0x02, 0x01]);
    // offset 小端：0x06, 0x05, 0x04, 0x03
    assert_eq!(buf[2..6], [0x06, 0x05, 0x04, 0x03]);
    // value_len 小端：0x0a, 0x09, 0x08, 0x07
    assert_eq!(buf[6..10], [0x0a, 0x09, 0x08, 0x07]);
}

// ════════════════════════════════════════════════════════════════
// encode ↔ decode 往返
// ════════════════════════════════════════════════════════════════

/// encode→decode 往返恒等（典型值）
#[test]
fn encode_decode_roundtrip_preserves_fields() {
    let original = VLogRef {
        segment_id: 42,
        offset: 100_000,
        value_len: 4096,
    };

    let restored = VLogRef::decode(&original.encode()).expect("decode");

    assert_eq!(restored, original);
}

/// 全零字段往返
#[test]
fn encode_decode_roundtrip_zero_fields() {
    let original = VLogRef {
        segment_id: 0,
        offset: 0,
        value_len: 0,
    };

    let restored = VLogRef::decode(&original.encode()).expect("decode");

    assert_eq!(restored, original);
}

/// 最大值字段往返（边界）
#[test]
fn encode_decode_roundtrip_max_fields() {
    let original = VLogRef {
        segment_id: u16::MAX,
        offset: u32::MAX,
        value_len: u32::MAX,
    };

    let restored = VLogRef::decode(&original.encode()).expect("decode");

    assert_eq!(restored, original);
}

// ════════════════════════════════════════════════════════════════
// decode —— 错误路径与超长缓冲
// ════════════════════════════════════════════════════════════════

/// 空缓冲 → None
#[test]
fn decode_empty_buffer_is_none() {
    assert!(VLogRef::decode(&[]).is_none());
}

/// 短缓冲（9 字节，差 1）→ None
#[test]
fn decode_short_buffer_is_none() {
    assert!(VLogRef::decode(&[0u8; 9]).is_none());
}

/// 超长缓冲：解码前 10 字节，忽略尾部多余字节
#[test]
fn decode_ignores_trailing_bytes_beyond_ref_size() {
    let v = VLogRef {
        segment_id: 7,
        offset: 99,
        value_len: 5,
    };
    let mut buf = v.encode().to_vec();
    buf.extend_from_slice(&[0xFF, 0xEE]); // 追加尾部

    let restored = VLogRef::decode(&buf).expect("decode");

    assert_eq!(restored, v);
}

/// 全 0xFF 缓冲解码为各字段最大值
#[test]
fn decode_all_ones_yields_max_fields() {
    let restored = VLogRef::decode(&[0xFF; VLOG_REF_SIZE]).expect("decode");

    assert_eq!(restored.segment_id, u16::MAX);
    assert_eq!(restored.offset, u32::MAX);
    assert_eq!(restored.value_len, u32::MAX);
}

// ════════════════════════════════════════════════════════════════
// PartialEq / Copy
// ════════════════════════════════════════════════════════════════

/// 相同字段相等；任一字段不同则不等
#[test]
fn vlog_ref_equality_is_field_wise() {
    let a = VLogRef {
        segment_id: 1,
        offset: 2,
        value_len: 3,
    };
    let b = a; // Copy
    assert_eq!(a, b);

    assert_ne!(
        a,
        VLogRef {
            segment_id: 99,
            offset: 2,
            value_len: 3
        }
    );
    assert_ne!(
        a,
        VLogRef {
            segment_id: 1,
            offset: 99,
            value_len: 3
        }
    );
    assert_ne!(
        a,
        VLogRef {
            segment_id: 1,
            offset: 2,
            value_len: 99
        }
    );
}

// ════════════════════════════════════════════════════════════════
// proptest —— 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：任意 VLogRef encode→decode 往返恒等
#[test]
fn proptest_encode_decode_roundtrip_identity() {
    proptest!(|(seg in any::<u16>(), off in any::<u32>(), len in any::<u32>())| {
        let original = VLogRef {
            segment_id: seg,
            offset: off,
            value_len: len,
        };
        let restored = VLogRef::decode(&original.encode()).expect("decode 不应失败");
        prop_assert_eq!(restored, original);
    });
}

/// 不变量：任意长度 < VLOG_REF_SIZE 的缓冲 decode 必为 None
#[test]
fn proptest_short_buffer_always_none() {
    proptest!(|(n in 0usize..VLOG_REF_SIZE, fill in any::<u8>())| {
        let buf = vec![fill; n];
        prop_assert!(VLogRef::decode(&buf).is_none(), "长度 {} < {} 必须返回 None", n, VLOG_REF_SIZE);
    });
}
