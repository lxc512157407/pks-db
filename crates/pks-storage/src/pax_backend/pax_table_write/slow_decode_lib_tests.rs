use super::*;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::binary_codec::encode_value_to_bytes;
use pks_common::storage_backend::VarLenBuffer;

type Dec = (ColAcc, Vec<Vec<bool>>);

fn nulls() -> Vec<Vec<bool>> {
    vec![vec![false; 4]]
}
fn compact(v: &CompactValue) -> Vec<u8> {
    let mut b = Vec::new();
    encode_value_to_bytes(v, &mut b);
    b
}

fn dec_i64(payload: &[u8], tagged: bool) -> Dec {
    let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
    let mut ns = nulls();
    PaxTable::decode_slow_i64(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
    (accs.pop().expect("acc"), ns)
}
fn dec_f64(payload: &[u8], tagged: bool) -> Dec {
    let mut accs = vec![ColAcc::F64(Vec::new(), f64::MAX, f64::MIN)];
    let mut ns = nulls();
    PaxTable::decode_slow_f64(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
    (accs.pop().expect("acc"), ns)
}
fn dec_bool(payload: &[u8], tagged: bool) -> Dec {
    let mut accs = vec![ColAcc::Bool(Vec::new())];
    let mut ns = nulls();
    PaxTable::decode_slow_bool(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
    (accs.pop().expect("acc"), ns)
}
fn dec_str(payload: &[u8], tagged: bool) -> Dec {
    let mut accs = vec![ColAcc::Str(VarLenBuffer::with_capacity(8))];
    let mut ns = nulls();
    PaxTable::decode_slow_str(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
    (accs.pop().expect("acc"), ns)
}

fn i64_of(d: &Dec) -> (Vec<i64>, i64, i64, bool) {
    match &d.0 {
        ColAcc::I64(v, min, max) => (v.clone(), *min, *max, d.1[0][0]),
        _ => panic!("acc 类型错"),
    }
}
fn f64_of(d: &Dec) -> (Vec<f64>, f64, f64, bool) {
    match &d.0 {
        ColAcc::F64(v, min, max) => (v.clone(), *min, *max, d.1[0][0]),
        _ => panic!("acc 类型错"),
    }
}

#[test]
fn r22_slow_i64_all_arms() {
    // V3 raw：8B LE 直读 + min/max 收敛
    let (v, min, max, null) = i64_of(&dec_i64(&7i64.to_le_bytes(), false));
    assert_eq!((v.as_slice(), min, max, null), (&[7][..], 7, 7, false));

    // V2 tagged：tag 0x02 + XOR 符号翻转（负值还原）
    let mut payload = vec![0x02u8];
    payload.extend_from_slice(&((-5i64 as u64) ^ 0x8000000000000000).to_le_bytes());
    let (v, min, max, null) = i64_of(&dec_i64(&payload, true));
    assert_eq!((v.as_slice(), min, max, null), (&[-5][..], -5, -5, false));

    // CompactValue 回退（canonical tag 非 0x02 特例）：F64 降位 / U64 映射 /
    // 异型 → null。payload 直接用 canonical CV 编码（首字节即类型 tag）。
    let payload = compact(&CompactValue::F64(2.9));
    let (v, .., null) = i64_of(&dec_i64(&payload, true));
    assert_eq!(v.as_slice(), &[2]);
    assert!(!null);
    let payload = compact(&CompactValue::U64(9));
    let (v, .., null) = i64_of(&dec_i64(&payload, true));
    assert_eq!(v.as_slice(), &[9]);
    let payload = compact(&CompactValue::String("zz".into()));
    let (_, .., null) = i64_of(&dec_i64(&payload, true));
    assert!(null, "异型 CompactValue 应置 null");

    // 截断契约：!tagged 不足 8B / tagged 空 payload → null + 0 占位
    let (_, .., null) = i64_of(&dec_i64(&[1u8, 2], false));
    assert!(null);
    let (_, .., null) = i64_of(&dec_i64(&[], true));
    assert!(null);

    // decode_i64_from_compact 直调（I64/U64 映射 / 异型 null+0 占位三臂）
    for (cv, want, want_null) in [
        (CompactValue::I64(-8), Some(-8i64), false),
        (CompactValue::U64(9), Some(9), false),
        (CompactValue::String("x".into()), Some(0), true),
    ] {
        let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
        let mut ns = nulls();
        let payload = compact(&cv);
        let mut pos = 0;
        let val = match &mut accs[0] {
            ColAcc::I64(v, min, max) => {
                PaxTable::decode_i64_from_compact(&payload, &mut pos, v, min, max, &mut ns, 0, 0);
                v.last().copied()
            }
            _ => unreachable!(),
        };
        assert_eq!(val, want, "cv={cv:?}");
        assert_eq!(ns[0][0], want_null);
    }
}

#[test]
fn r22_slow_f64_all_arms() {
    // 编码器 = 解码对合的逆：负数（符号位 1）→ 全翻；正数 → 翻符号位
    let flip = |b: u64| if b >> 63 == 1 { !b } else { b ^ (1 << 63) };
    // V3 raw IEEE 754
    let (v, min, max, null) = f64_of(&dec_f64(&1.5f64.to_le_bytes(), false));
    assert_eq!(
        (v.as_slice(), min, max, null),
        (&[1.5][..], 1.5, 1.5, false)
    );
    // V2 tagged sign-flip（负值经翻转可还原）
    let mut payload = vec![0x04u8];
    payload.extend_from_slice(&flip((-2.25f64).to_bits()).to_le_bytes());
    let (v, min, max, null) = f64_of(&dec_f64(&payload, true));
    assert_eq!(
        (v.as_slice(), min, max, null),
        (&[-2.25][..], -2.25, -2.25, false)
    );
    // CompactValue 回退：I64 升位 / 异型 → null
    let payload = compact(&CompactValue::I64(3));
    let (v, .., null) = f64_of(&dec_f64(&payload, true));
    assert_eq!(v.as_slice(), &[3.0]);
    let payload = compact(&CompactValue::String("x".into()));
    let (_, .., null) = f64_of(&dec_f64(&payload, true));
    assert!(null);
    // 截断契约
    let (_, .., null) = f64_of(&dec_f64(&[1u8], false));
    assert!(null);
    let (_, .., null) = f64_of(&dec_f64(&[], true));
    assert!(null);
    // decode_f64_from_compact 异型 null 臂
    let mut accs = vec![ColAcc::F64(Vec::new(), f64::MAX, f64::MIN)];
    let mut ns = nulls();
    let payload = compact(&CompactValue::Bool(true));
    let mut pos = 0;
    match &mut accs[0] {
        ColAcc::F64(v, min, max) => {
            PaxTable::decode_f64_from_compact(&payload, &mut pos, v, min, max, &mut ns, 0, 0)
        }
        _ => unreachable!(),
    }
    assert!(ns[0][0]);
}

#[test]
fn r22_slow_bool_all_arms() {
    // V3 raw 1B
    let (acc, ns) = dec_bool(&[1u8], false);
    match &acc {
        ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[true]),
        _ => panic!("acc 类型错"),
    }
    assert!(!ns[0][0]);
    // V2 tagged 0x01 + 1B
    let (acc, _) = dec_bool(&[0x01, 0], true);
    match &acc {
        ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[false]),
        _ => panic!("acc 类型错"),
    }
    // CompactValue 回退：canonical Bool tag=0x01 恰落 V2 臂（同语义）/
    // I64 异型 → null
    let payload = compact(&CompactValue::Bool(true));
    let (acc, _) = dec_bool(&payload, true);
    match &acc {
        ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[true]),
        _ => panic!("acc 类型错"),
    }
    let payload = compact(&CompactValue::I64(1));
    let (_, ns) = dec_bool(&payload, true);
    assert!(ns[0][0]);
    // 截断：!tagged 空 / tagged 0x01 无值字节 / tagged 空 payload
    for (payload, tagged) in [(&[][..], false), (&[0x01u8][..], true), (&[][..], true)] {
        let (_, ns) = dec_bool(payload, tagged);
        assert!(ns[0][0], "payload={payload:?} 应置 null");
    }
    // 类型不匹配静默跳过（早退臂）
    let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
    let mut ns = nulls();
    PaxTable::decode_slow_bool(&[1u8], &mut 0, &mut accs, &mut ns, 0, 0, false);
    assert!(ns[0][0] == false && matches!(accs[0], ColAcc::I64(_, _, _)));
}

#[test]
fn r22_slow_str_all_arms() {
    // V3 raw：[4B len][bytes]
    let mut payload = 5u32.to_le_bytes().to_vec();
    payload.extend_from_slice(b"hello");
    let (acc, ns) = dec_str(&payload, false);
    match &acc {
        ColAcc::Str(v) => assert_eq!(v.get_str(0), Some("hello")),
        _ => panic!("acc 类型错"),
    }
    assert!(!ns[0][0]);
    // len 越界 → null + 空串占位
    let mut payload = 10u32.to_le_bytes().to_vec();
    payload.extend_from_slice(b"ab");
    let (_, ns) = dec_str(&payload, false);
    assert!(ns[0][0]);
    // 头都不足 4B → null
    let (_, ns) = dec_str(&[1u8, 2], false);
    assert!(ns[0][0]);
    // tagged CompactValue：String / SmallStr / Json 解出；异型置 null
    let cases: Vec<CompactValue> = vec![
        CompactValue::String("full".into()),
        CompactValue::SmallStr(pks_common::value::SmallStr::new("sm").unwrap()),
        CompactValue::Json(serde_json::json!({"k": 1})),
        CompactValue::I64(3),
    ];
    for (i, cv) in cases.iter().enumerate() {
        let payload = compact(cv);
        let (_, ns) = dec_str(&payload, true);
        assert_eq!(ns[0][0], i == 3, "case {i} null 语义");
    }
    // tagged 空 payload → null
    let (_, ns) = dec_str(&[], true);
    assert!(ns[0][0]);
    // 类型不匹配静默跳过（早退臂）
    let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
    let mut ns = nulls();
    PaxTable::decode_slow_str(b"abc", &mut 0, &mut accs, &mut ns, 0, 0, false);
    assert!(!ns[0][0]);
}
