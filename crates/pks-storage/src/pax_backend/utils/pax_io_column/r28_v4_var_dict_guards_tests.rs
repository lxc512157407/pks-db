//! r28_v4_var_dict_guards_tests（自 pax_io_column.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue};
use std::sync::Arc;

fn region_bytes(payload: &[u8]) -> Vec<u8> {
    let mut r = Vec::with_capacity(payload.len() + 9);
    r.push(0u8);
    r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    r.extend_from_slice(payload);
    r
}

/// v4-var 帧：body = [phys][width=0][validity][offsets 差分][bytes][zm]。
fn v4_var_frame(n: u32, phys: u8, validity: &[u8], offsets_diff: &[u8], bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(phys);
    body.push(0u8); // 变长 width 占位
    body.extend_from_slice(&region_bytes(validity));
    body.extend_from_slice(&region_bytes(offsets_diff));
    body.extend_from_slice(&region_bytes(bytes));
    body.push(0u8);
    let mut f = Vec::new();
    f.extend_from_slice(&n.to_le_bytes());
    f.extend_from_slice(&ENC_TAG_V4_VAR.to_le_bytes());
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&body);
    f
}

/// v4-dict 帧：body = [phys][width=0][validity][码本][码流][zm]。
fn v4_dict_frame(n: u32, phys: u8, validity: &[u8], codebook: &[u8], codes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(phys);
    body.push(0u8);
    body.extend_from_slice(&region_bytes(validity));
    body.extend_from_slice(&region_bytes(codebook));
    body.extend_from_slice(&region_bytes(codes));
    body.push(0u8);
    let mut f = Vec::new();
    f.extend_from_slice(&n.to_le_bytes());
    f.extend_from_slice(&ENC_TAG_V4_DICT.to_le_bytes());
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&body);
    f
}

fn read_err(f: &[u8], what: &str) -> io::Error {
    match read_column_block_from_slice(f) {
        Err(e) => e,
        Ok(_) => panic!("{what} 应 Err"),
    }
}

/// v4-var 往返（差分 offsets 还原）+ skip O(1)。
#[test]
fn r28_var_roundtrip_and_skip() {
    // ["a","bb",""] 绝对 offsets [0,1,3,3] → 差分 u32 [0,1,2,0]
    let validity = [0u8; 1];
    let mut offsets_diff = Vec::new();
    for d in [0u32, 1, 2, 0] {
        offsets_diff.extend_from_slice(&d.to_le_bytes());
    }
    let bytes = b"abb";
    let f = v4_var_frame(3, PHYS_STR, &validity, &offsets_diff, bytes);
    let (blk, _) = read_column_block_from_slice(&f).expect("var 读回");
    match &blk.data {
        TypedColumn::Str(v) => {
            assert_eq!(v.get_str(0), Some("a"));
            assert_eq!(v.get_str(1), Some("bb"));
            assert_eq!(v.get_str(2), Some(""));
        }
        other => panic!("var Str 读回变体错: {other:?}"),
    }
    assert_eq!(
        skip_column_block_from_slice(&f).expect("var skip"),
        f.len(),
        "O(1) 跳帧消费整帧"
    );
}

/// v4-var 守卫：frame_len=0 / offsets 尺寸失配 / from_raw 不变量 / 未知 phys。
#[test]
fn r28_var_guards() {
    let validity = [0u8; 1];
    // frame_len 非法（0）
    let mut f = v4_var_frame(2, PHYS_STR, &validity, &[0, 0, 0], b"");
    f[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert!(
        read_err(&f, "frame_len=0")
            .to_string()
            .contains("frame_len invalid")
    );
    // offsets 尺寸失配：n=3 需 16B 只给 8B
    let f = v4_var_frame(3, PHYS_STR, &validity, &[0; 8], b"abc");
    assert!(
        read_err(&f, "offsets 失配")
            .to_string()
            .contains("offsets size mismatch")
    );
    // from_raw 不变量：cumsum 后尾偏移 6 ≠ bytes.len 1（消息在 from_raw 内部）
    // 判据 locale 稳定：en 模板含 "invariant"，zh_CN 目录模板含 "不变量"。
    let mut off = Vec::new();
    for d in [0u32, 5, 1] {
        off.extend_from_slice(&d.to_le_bytes());
    }
    let f = v4_var_frame(2, PHYS_STR, &validity, &off, b"x");
    let msg = read_err(&f, "不变量").to_string();
    assert!(
        msg.contains("invariant") || msg.contains("不变量"),
        "实际消息见上: {msg}"
    );
    // 未知 phys（变长只认 STR/BYTES）——内容合法，只错 phys 位
    let mut off1 = Vec::new();
    for d in [0u32, 1] {
        off1.extend_from_slice(&d.to_le_bytes());
    }
    let f = v4_var_frame(1, PHYS_I64, &validity, &off1, b"q");
    assert!(
        read_err(&f, "未知 phys")
            .to_string()
            .contains("v4 var unknown phys")
    );
}

/// v4-dict 往返（null 行码位占位）+ skip。
#[test]
fn r28_dict_roundtrip_and_skip() {
    // distinct=2 ["aa","b"]，codes [0,1,0]，row0 null
    let validity = [0b001u8]; // row0 null（bit=1 null）
    let mut codebook = 2u32.to_le_bytes().to_vec();
    codebook.extend_from_slice(&2u32.to_le_bytes());
    codebook.extend_from_slice(b"aa");
    codebook.extend_from_slice(&1u32.to_le_bytes());
    codebook.extend_from_slice(b"b");
    let f = v4_dict_frame(3, PHYS_STR, &validity, &codebook, &[0, 1, 0]);
    let (blk, _) = read_column_block_from_slice(&f).expect("dict 读回");
    assert!(blk.null_bitmap[0], "row0 应 null");
    match &blk.data {
        TypedColumn::Str(v) => {
            assert_eq!(v.get_str(1), Some("b"));
            assert_eq!(v.get_str(2), Some("aa"));
        }
        other => panic!("dict Str 读回变体错: {other:?}"),
    }
    assert_eq!(
        skip_column_block_from_slice(&f).expect("dict skip"),
        f.len()
    );
}

/// v4-dict 守卫：码本过短 / distinct 越界 / 条目头截断 / 条目过长 /
/// 条目截断 / 码流尺寸失配 / 码越界 / 未知 phys。
#[test]
fn r28_dict_guards() {
    let validity = [0u8; 1];
    // 码本 <4B
    let f = v4_dict_frame(1, PHYS_STR, &validity, &[1, 2, 3], &[0]);
    assert!(
        read_err(&f, "码本过短")
            .to_string()
            .contains("codebook too short")
    );
    // distinct=0：v1.13 合法化（全 null 串列 try_dict_raw 可产出——nation.pax
    // 迁移对拍实证写读不一致后放宽）。全 null 列 validity 应全 1
    //（原构造 validity 全 0 = 非 null 行却无码本 = 非法组合）
    let mut cb = 0u32.to_le_bytes().to_vec();
    let all_null_validity = [0b1u8; 1];
    let f = v4_dict_frame(1, PHYS_STR, &all_null_validity, &cb, &[0]);
    assert!(
        crate::pax_backend::utils::pax_io_column::read_column_block_from_slice(&f).is_ok(),
        "distinct=0（全 null 列）应合法"
    );
    // distinct=257
    cb.clear();
    cb.extend_from_slice(&257u32.to_le_bytes());
    let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
    assert!(
        read_err(&f, "distinct=257")
            .to_string()
            .contains("distinct out of range")
    );
    // 条目头截断（distinct=1 但 len 字段缺失）
    cb.clear();
    cb.extend_from_slice(&1u32.to_le_bytes());
    let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
    assert!(
        read_err(&f, "条目头截断")
            .to_string()
            .contains("entry header truncated")
    );
    // 条目过长（len > 1<<24）
    cb.extend_from_slice(&(0x200_0000u32).to_le_bytes());
    let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
    assert!(
        read_err(&f, "条目过长")
            .to_string()
            .contains("entry too long")
    );
    // 条目截断（len=5 只给 2B）
    cb.truncate(4);
    cb.extend_from_slice(&5u32.to_le_bytes());
    cb.extend_from_slice(b"ab");
    let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
    assert!(
        read_err(&f, "条目截断")
            .to_string()
            .contains("entry truncated")
    );
    // 合法码本 + 码流尺寸失配
    cb.truncate(4);
    cb.extend_from_slice(&1u32.to_le_bytes());
    cb.extend_from_slice(b"z");
    let f = v4_dict_frame(2, PHYS_STR, &validity, &cb, &[0]); // n=2 codes 只有 1
    assert!(
        read_err(&f, "码流失配")
            .to_string()
            .contains("codes size mismatch")
    );
    // 码越界（code=9，distinct=1）
    let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[9]);
    assert!(
        read_err(&f, "码越界")
            .to_string()
            .contains("code out of range")
    );
    // 未知 phys（dict 只认 STR）
    let f = v4_dict_frame(1, PHYS_BYTES, &validity, &cb, &[0]);
    assert!(
        read_err(&f, "未知 phys")
            .to_string()
            .contains("v4 dict unknown phys")
    );
}

/// region is_comp 非法值 → read_region Err（508-526 对位臂）。
#[test]
fn r28_region_is_comp_guard() {
    let mut body = Vec::new();
    body.push(PHYS_STR);
    body.push(0u8);
    body.push(2u8); // is_comp=2 非法
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.push(0u8);
    body.push(0u8); // zm flag
    let mut f = Vec::new();
    f.extend_from_slice(&1u32.to_le_bytes());
    f.extend_from_slice(&ENC_TAG_V4_VAR.to_le_bytes());
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&body);
    assert!(read_column_block_from_slice(&f).is_err(), "is_comp=2 应拒");
}
