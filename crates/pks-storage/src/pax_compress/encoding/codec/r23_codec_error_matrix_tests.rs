use super::*;

use crate::columnar_store::ColumnValue;



#[test]

fn r23_rle_roundtrip_and_guards() {

    // 纯 I64 双值列往返（RLE run 语义；混合类型分诊不定，不在断言面）

    let vals = vec![ColumnValue::I64(7), ColumnValue::I64(7)];

    let buf = encode_column(&vals);

    assert_eq!(decode_column(&buf).unwrap(), vals);



    // run count 超界

    let mut bad = 0xFFFFFFFFu32.to_le_bytes().to_vec();

    bad.push(0x01);

    bad.extend_from_slice(&1i64.to_le_bytes());

    assert!(decode_rle(&bad).is_err(), "run count 超界应拒");



    // 尾截断：count 后无 tag（decode_single_value EOF）

    assert!(decode_rle(&1u32.to_le_bytes().to_vec()).is_err());

    // I64 截断

    let mut b = 1u32.to_le_bytes().to_vec();

    b.push(0x01);

    b.extend_from_slice(&[1, 2]);

    assert!(decode_rle(&b).is_err());

    // F64 截断

    let mut b = 1u32.to_le_bytes().to_vec();

    b.push(0x02);

    b.extend_from_slice(&[1; 4]);

    assert!(decode_rle(&b).is_err());

    // Str 数据越界

    let mut b = 1u32.to_le_bytes().to_vec();

    b.push(0x03);

    b.extend_from_slice(&5u32.to_le_bytes());

    b.extend_from_slice(b"ab");

    assert!(decode_rle(&b).is_err());

    // Bool 缺值

    let mut b = 1u32.to_le_bytes().to_vec();

    b.push(0x04);

    assert!(decode_rle(&b).is_err());

    // 未知 tag → Null 退化

    let mut b = 1u32.to_le_bytes().to_vec();

    b.push(0x7F);

    assert_eq!(decode_rle(&b).unwrap(), vec![ColumnValue::Null]);

}



#[test]

fn r23_delta_degrade_arms() {

    // 非 I64 → 0 映射臂

    let mut buf = Vec::new();

    encode_delta(

        &[ColumnValue::Bool(true), ColumnValue::Bool(false)],

        &mut buf,

    );

    assert_eq!(

        decode_delta(&buf).unwrap(),

        vec![ColumnValue::I64(0), ColumnValue::I64(0)]

    );

    // 空列只落 count 头

    let mut buf = Vec::new();

    encode_delta(&[], &mut buf);

    assert!(decode_delta(&buf).unwrap().is_empty());

}



#[test]

fn r23_bitpack_degrade_and_guards() {

    // 非 I64 → 0 映射臂

    let mut buf = Vec::new();

    encode_bitpack(&[ColumnValue::Bool(true)], &mut buf);

    assert_eq!(decode_bitpack(&buf).unwrap(), vec![ColumnValue::I64(0)]);

    // 大跨度回退 raw i64 车道（编码 238-240 / 解码 _ 臂 282-285）

    let wide = vec![ColumnValue::I64(0), ColumnValue::I64(1 << 40)];

    let mut buf = Vec::new();

    encode_bitpack(&wide, &mut buf);

    assert_eq!(decode_bitpack(&buf).unwrap(), wide);

    // count 超界

    let mut bad = 0xFFFFFFFFu32.to_le_bytes().to_vec();

    bad.extend_from_slice(&0i64.to_le_bytes());

    assert!(decode_bitpack(&bad).is_err());

    // count=0 早退

    let mut z = 0u32.to_le_bytes().to_vec();

    z.extend_from_slice(&0i64.to_le_bytes());

    assert!(decode_bitpack(&z).unwrap().is_empty());

}



#[test]

fn r23_dictionary_guards() {

    // 非 Str → "" 码本臂

    let mut buf = Vec::new();

    encode_dictionary(&[ColumnValue::I64(1), ColumnValue::I64(1)], &mut buf);

    assert_eq!(

        decode_dictionary(&buf).unwrap(),

        vec![

            ColumnValue::Str(String::new()),

            ColumnValue::Str(String::new())

        ]

    );

    // dict_size 超界

    assert!(decode_dictionary(&0xFFFFFFFFu32.to_le_bytes().to_vec()).is_err());

    // 码本条目截断 break → mask 读失败 → Ok(empty)

    let mut b = 1u32.to_le_bytes().to_vec();

    b.extend_from_slice(&[0xFF]);

    assert!(decode_dictionary(&b).unwrap().is_empty());

    // mask_len 超界

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());

    assert!(decode_dictionary(&b).is_err());

    // index_count 超界

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&0u32.to_le_bytes());

    b.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());

    assert!(decode_dictionary(&b).is_err());

    // 索引段截断提前终止

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&0u32.to_le_bytes());

    b.extend_from_slice(&2u32.to_le_bytes());

    b.extend_from_slice(&0u32.to_le_bytes());

    assert_eq!(

        decode_dictionary(&b).unwrap().len(),

        1,

        "第二个索引截断应提前终止"

    );

    // idx 超出码本 → Null

    let mut b = 1u32.to_le_bytes().to_vec();

    b.extend_from_slice(&1u32.to_le_bytes());

    b.extend_from_slice(b"a");

    b.extend_from_slice(&0u32.to_le_bytes());

    b.extend_from_slice(&1u32.to_le_bytes());

    b.extend_from_slice(&5u32.to_le_bytes());

    assert_eq!(decode_dictionary(&b).unwrap(), vec![ColumnValue::Null]);

}



#[test]

fn r23_fsst_roundtrip_and_guards() {

    // 往返（含 null 交织）

    let vals = vec![

        ColumnValue::Str("http://a".into()),

        ColumnValue::Null,

        ColumnValue::Str("http://b".into()),

    ];

    let payload = encode_fsst_payload(&vals);

    assert_eq!(decode_fsst(&payload).unwrap(), vals);

    // 非 Str → "" 臂

    let payload = encode_fsst_payload(&[ColumnValue::I64(3)]);

    assert_eq!(

        decode_fsst(&payload).unwrap(),

        vec![ColumnValue::Str(String::new())]

    );

    // blob 长度越界

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&10u32.to_le_bytes());

    b.extend_from_slice(&[1, 2, 3]);

    assert!(decode_fsst(&b).is_err());

    // 字符串序列截断：compress 一个自带截断串的 concat

    let mut concat = 5u32.to_le_bytes().to_vec();

    concat.extend_from_slice(b"ab");

    let blob = omnizip_fsst::compress(&concat).unwrap_or(concat.clone());

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&(blob.len() as u32).to_le_bytes());

    b.extend_from_slice(&blob);

    assert!(decode_fsst(&b).is_err(), "截断串重建应报 UnexpectedEof");

}



#[test]

fn r23_single_value_guards() {

    // encode_single_value 非 Null/I64/F64/Str/Bool 变体退化 Null tag

    // （Date/I8/Decimal 等走 `_` 臂；Bool 有专属 0x04 臂不在此列）

    let mut buf = Vec::new();

    encode_single_value(&ColumnValue::Date(100), &mut buf);

    assert_eq!(buf, vec![0x00], "Date 经 RLE 单值通道退化为 Null tag");

}



/// decode_fsst 早返/守卫族（482-509）：空输入 / mask_len 超界 /

/// mask 字读取失败 / blob_len 读取失败 / 垃圾 blob 解压失败。

#[test]

fn r23_fsst_early_returns() {

    assert!(decode_fsst(&[]).unwrap().is_empty(), "空输入 Ok(empty)");

    // mask 字读取失败（只有 4/8 字节）→ Ok(empty)

    let mut b = 1u32.to_le_bytes().to_vec();

    b.extend_from_slice(&[0u8; 4]);

    assert!(decode_fsst(&b).unwrap().is_empty());

    // mask_len 超界

    assert!(decode_fsst(&0xFFFFFFFFu32.to_le_bytes().to_vec()).is_err());

    // mask_len=0 即结束 → blob_len 读取失败 → Ok(empty)

    assert!(decode_fsst(&0u32.to_le_bytes().to_vec()).unwrap().is_empty());

    // 垃圾 blob → decompress 失败或重建截断，二者必居其一 Err

    let mut b = 0u32.to_le_bytes().to_vec();

    b.extend_from_slice(&4u32.to_le_bytes());

    b.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    assert!(decode_fsst(&b).is_err(), "垃圾 blob 应报错");

}

