//! 深靶点 mutation 专用轻量 target（plan41-R21）。
//!
//! 用途：`cargo mutants --test deep_targets_mutation_tests` 的每 mutant
//! 验证面——只跑 wal_codec + pax_compress 深靶断言（秒级），使每 mutant
//! 成本从全量 lib 套件（572s）降到 ~2s。断言面与 src 内嵌深靶测试同源，
//! 全部走 pub API（PaxWalEntry / pax_compress / columnar_store）。
//!
//! 口径注记：score = 该 target 对 4 个深靶文件的杀灭率，非全量套件口径；
//! 未被本 target 覆盖的 mutant 记 missed 属预期（ledger 已注记）。

use pks_storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_storage::pax_backend::wal_codec::{PaxWalEntry, PaxWalOp};
use pks_storage::pax_compress::{
    compress_column, compress_columns, deserialize_column, serialize_column,
    serialize_column_values, CompressConfig, CompressedColumn, CompressStats,
};

use std::collections::HashMap;

// ══════════════════ wal_codec 深靶 ══════════════════

fn fields(pairs: &[(&str, serde_json::Value)]) -> HashMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn rt(e: PaxWalEntry) -> PaxWalEntry {
    let bytes = e.encode();
    PaxWalEntry::decode(&bytes).expect("decode")
}

#[test]
fn wal_insert_all_value_types_roundtrip() {
    let f = fields(&[
        ("n", serde_json::json!(-42)),
        ("f", serde_json::json!(2.5)),
        ("s", serde_json::json!("txt")),
        ("b", serde_json::json!(true)),
        ("z", serde_json::Value::Null),
        ("arr", serde_json::json!([1, "a", null])),
        ("obj", serde_json::json!({"k": "v"})),
        ("u", serde_json::json!("数据库")),
    ]);
    let back = rt(PaxWalEntry {
        table: "t1".into(),
        key: i64::MAX,
        op: PaxWalOp::Insert(f.clone()),
    });
    assert_eq!(back.table, "t1");
    assert_eq!(back.key, i64::MAX);
    match back.op {
        PaxWalOp::Insert(g) => {
            assert_eq!(g.len(), f.len(), "字段数守恒");
            assert_eq!(g["n"], serde_json::json!(-42));
            assert_eq!(g["f"], serde_json::json!(2.5));
            assert_eq!(g["s"], serde_json::json!("txt"));
            assert_eq!(g["b"], serde_json::json!(true));
            assert_eq!(g["z"], serde_json::Value::Null);
            assert!(g["arr"].is_array(), "数组保结构");
            assert_eq!(g["arr"][0], serde_json::json!(1));
            assert!(g["obj"].is_object(), "对象保结构");
            assert_eq!(g["u"], serde_json::json!("数据库"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn wal_update_partial_and_delete_min_frame() {
    let back = rt(PaxWalEntry {
        table: "u".into(),
        key: -7,
        op: PaxWalOp::Update(fields(&[("v", serde_json::json!(99))])),
    });
    match back.op {
        PaxWalOp::Update(f) => assert_eq!(f["v"], serde_json::json!(99)),
        other => panic!("{other:?}"),
    }

    let e = PaxWalEntry { table: "d".into(), key: 5, op: PaxWalOp::Delete };
    let bytes = e.encode();
    assert!(bytes.len() < 20, "Delete 帧无负载");
    let back = rt(e);
    assert!(matches!(back.op, PaxWalOp::Delete));
}

#[test]
fn wal_bool_false_zero_byte_and_nonzero_true() {
    let e = PaxWalEntry {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Insert(fields(&[("b", serde_json::json!(false))])),
    };
    let bytes = e.encode();
    assert_eq!(*bytes.last().unwrap(), 0, "false 编码 0 字节");
    let back = PaxWalEntry::decode(&bytes).unwrap();
    match back.op {
        PaxWalOp::Insert(f) => assert_eq!(f["b"], serde_json::json!(false)),
        other => panic!("{other:?}"),
    }

    let mut bytes = PaxWalEntry {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Insert(fields(&[("b", serde_json::json!(true))])),
    }
    .encode();
    let n = bytes.len();
    bytes[n - 1] = 0x07;
    let back = PaxWalEntry::decode(&bytes).unwrap();
    match back.op {
        PaxWalOp::Insert(f) => assert_eq!(f["b"], serde_json::json!(true), "非零字节=true"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn wal_u64_beyond_i64_falls_to_f64_tag() {
    let e = PaxWalEntry {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Insert(fields(&[("n", serde_json::json!(18_446_744_073_709_551_615u64))])),
    };
    let bytes = e.encode();
    let back = PaxWalEntry::decode(&bytes).unwrap();
    match back.op {
        PaxWalOp::Insert(f) => assert_eq!(
            f["n"].as_f64().unwrap(),
            18_446_744_073_709_551_615.0,
            "u64 溢出走 f64 兜底"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn wal_f64_specials_roundtrip() {
    let f = fields(&[
        ("a", serde_json::json!(-0.0)),
        ("b", serde_json::json!(f64::MAX)),
        ("c", serde_json::json!(-f64::MIN)),
        ("d", serde_json::json!(f64::MIN_POSITIVE)),
    ]);
    let back = rt(PaxWalEntry { table: "t".into(), key: 0, op: PaxWalOp::Insert(f) });
    match back.op {
        PaxWalOp::Insert(g) => {
            assert_eq!(g["a"].as_f64().unwrap(), -0.0);
            assert_eq!(g["b"].as_f64().unwrap(), f64::MAX);
            assert_eq!(g["c"].as_f64().unwrap(), -f64::MIN);
            assert!(g["d"].as_f64().unwrap() > 0.0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn wal_bad_tags_invalid_data() {
    // 未知 op tag
    let mut bytes = vec![];
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(b"t");
    bytes.extend_from_slice(&0i64.to_le_bytes());
    bytes.push(0x7F);
    let err = PaxWalEntry::decode(&bytes).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("bad op"));

    // 未知值 tag
    let mut bytes = vec![];
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(b"t");
    bytes.extend_from_slice(&0i64.to_le_bytes());
    bytes.push(0x01);
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.push(b'v');
    bytes.push(0x99);
    let err = PaxWalEntry::decode(&bytes).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("bad tag"));
}

#[test]
fn wal_json_body_errors() {
    let mut base = vec![];
    base.extend_from_slice(&1u16.to_le_bytes());
    base.extend_from_slice(b"t");
    base.extend_from_slice(&0i64.to_le_bytes());
    base.push(0x01);
    base.extend_from_slice(&1u16.to_le_bytes());
    base.extend_from_slice(&1u16.to_le_bytes());
    base.push(b'v');

    // 非法 UTF-8 JSON 体
    let mut b1 = base.clone();
    b1.push(0x05);
    b1.extend_from_slice(&2u32.to_le_bytes());
    b1.extend_from_slice(&[0xFF, 0xFE]);
    let err = PaxWalEntry::decode(&b1).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("utf8"));

    // 合法 UTF-8 非法 JSON
    let mut b2 = base;
    b2.push(0x05);
    b2.extend_from_slice(&1u32.to_le_bytes());
    b2.push(b'x');
    let err = PaxWalEntry::decode(&b2).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("json"));
}

#[test]
fn wal_truncation_boundary_matrix() {
    let full = PaxWalEntry {
        table: "tb".into(),
        key: 9,
        op: PaxWalOp::Insert(fields(&[("a", serde_json::json!(1))])),
    }
    .encode();
    assert!(full.len() > 13);
    for cut in [1usize, 2, 9, 10, 12, 13, 14, full.len() - 1] {
        assert!(
            PaxWalEntry::decode(&full[..cut]).is_err(),
            "cut={cut} 帧不完整应 Err"
        );
    }
    assert!(PaxWalEntry::decode(&[]).is_err());
}

#[test]
fn wal_field_count_beyond_u16_clamped() {
    let f: HashMap<String, serde_json::Value> = (0..65_536u32)
        .map(|i| (format!("f{i}"), serde_json::json!(i)))
        .collect();
    let bytes = PaxWalEntry { table: "wide".into(), key: 1, op: PaxWalOp::Insert(f) }.encode();
    let back = PaxWalEntry::decode(&bytes).expect("钳制后可解码");
    match back.op {
        PaxWalOp::Insert(g) => assert_eq!(g.len(), 65_535, "钳到 u16::MAX"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn wal_empty_name_and_empty_string_value() {
    let back = rt(PaxWalEntry {
        table: "t".into(),
        key: 3,
        op: PaxWalOp::Insert(fields(&[("", serde_json::json!("")), ("x", serde_json::json!(""))])),
    });
    match back.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.len(), 2);
            assert_eq!(f[""], serde_json::json!(""));
            assert_eq!(f["x"], serde_json::json!(""));
        }
        other => panic!("{other:?}"),
    }
}

// ══════════════════ pax_compress 压缩门深靶 ══════════════════

fn int_col(n: usize) -> ColumnBlock {
    ColumnBlock::from_values((0..n as i64).map(ColumnValue::I64).collect())
}

fn incompressible_bytes_col(count: usize, len: usize) -> ColumnBlock {
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let vals = (0..count)
        .map(|_| {
            let b: Vec<u8> = (0..len).map(|_| (next() & 0xFF) as u8).collect();
            ColumnValue::Bytes(b)
        })
        .collect();
    ColumnBlock::from_values(vals)
}

#[test]
fn compress_gates_matrix() {
    let config = CompressConfig::default();

    // row_count=0 门
    assert!(compress_column(&ColumnBlock::from_values(vec![]), &config).is_none());
    // enabled=false 门
    assert!(
        compress_column(&int_col(2000), &CompressConfig::disabled()).is_none(),
        "disabled 门优先于一切"
    );
    // min_size 门
    assert!(compress_column(&int_col(3), &config).is_none(), "小列不压");
    // ratio 门：全字节随机语料压不动
    assert!(
        compress_column(&incompressible_bytes_col(100, 64), &config).is_none(),
        "压不动返回 None"
    );
    // 成功路径 + row_count 权威
    let c = compress_column(&int_col(2000), &config).expect("可压");
    assert_eq!(c.row_count, 2000);
    assert!(c.compressed_size < c.original_size);
}

#[test]
fn compress_push_unfinalized_block_still_compresses() {
    let mut col = ColumnBlock::new();
    for i in 0..1000 {
        col.push(ColumnValue::I64(i));
    }
    let c = compress_column(&col, &CompressConfig::default())
        .expect("未 finalize 块也要压缩（row_count 权威行数）");
    assert_eq!(c.row_count, 1000);
    let back = pks_storage::pax_compress::decompress_column(&c).unwrap();
    assert_eq!(back.len(), 1000);
    assert_eq!(back[7], ColumnValue::I64(7));
}

#[test]
fn compress_decompress_limit_and_mismatch() {
    let c = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();

    // 解压上限
    let tiny = CompressConfig { max_decompress_size: 10, ..CompressConfig::default() };
    let err = pks_storage::pax_compress::decompress_column_with_config(&c, &tiny).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("exceeds limit"));

    // 边界：max_decompress_size == original_size 恰好相等 → 放行（> 语义，非 >=）
    let at_limit = CompressConfig {
        max_decompress_size: c.original_size,
        ..CompressConfig::default()
    };
    let back = pks_storage::pax_compress::decompress_column_with_config(&c, &at_limit)
        .expect("恰好等于上限应放行");
    assert_eq!(back.len(), 2000);

    // 尺寸失配
    let mut c2 = c.clone();
    c2.original_size += 1;
    let err = pks_storage::pax_compress::decompress_column(&c2).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("mismatch"));

    // 帧头损坏 → Err（zstd 帧级拒绝）
    let mut c3 = c;
    c3.data[1] ^= 0xFF;
    let err = pks_storage::pax_compress::decompress_column(&c3).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// min_size 门边界语义（< 严格小于）：serialize 恰好 256 字节的可压列不被跳过。
/// 16 行 × (1 tag + 4 len + 11 body) = 256 → 原 `<` 判定不跳过 → 压缩成功；
/// 变异 `==`/`<=` 时 256 命中门 → None → 断言失败。
#[test]
fn compress_min_size_boundary_is_strict_less() {
    // 单值列 16 行同串：zstd 字典化压缩率极高（ratio << 0.85），门后必然 Some
    let vals: Vec<ColumnValue> = vec![ColumnValue::Str("aaaaaaaaaaa".into()); 16];
    let col = ColumnBlock::from_values(vals);
    let c = compress_column(&col, &CompressConfig::default())
        .expect("original_size==min_size 严格小于语义应压缩");
    assert_eq!(c.original_size, 256, "语料边界自检：恰好 256 字节");
    assert_eq!(c.row_count, 16);
}

/// MAX_DECOMPRESS_SIZE 字面量锚（256 MiB）：常量被变异时此断言失败。
#[test]
fn max_decompress_size_literal_anchor() {
    assert_eq!(pks_storage::pax_compress::MAX_DECOMPRESS_SIZE, 268_435_456);
}

#[test]
fn compress_serde_roundtrip() {
    let c = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let json = serde_json::to_string(&c).unwrap();
    let back: CompressedColumn = serde_json::from_str(&json).unwrap();
    assert_eq!(back.data, c.data);
    assert_eq!(back.row_count, c.row_count);
    assert_eq!(back.original_size, c.original_size);
    assert_eq!(back.compressed_size, c.compressed_size);
}

#[test]
fn compress_columns_positions_and_stats() {
    let cols = vec![
        int_col(2000),
        int_col(3),
        ColumnBlock::from_values(vec![]),
        incompressible_bytes_col(100, 64),
    ];
    let out = compress_columns(&cols, &CompressConfig::default());
    assert_eq!(out.len(), 4);
    assert!(out[0].is_some());
    assert!(out[1].is_none());
    assert!(out[2].is_none());
    assert!(out[3].is_none());

    let st = CompressStats::from_results(&out);
    assert_eq!(st.total_columns, 4);
    assert_eq!(st.compressed_columns, 1);
    assert_eq!(st.original_bytes, out[0].as_ref().unwrap().original_size);
    assert_eq!(st.compressed_bytes, out[0].as_ref().unwrap().compressed_size);
    assert!((st.best_ratio - out[0].as_ref().unwrap().ratio).abs() < 1e-12);
}

// ══════════════════ pax_compress codec 序列化深靶 ══════════════════

#[test]
fn codec_variant_families_roundtrip() {
    let cases: Vec<Vec<ColumnValue>> = vec![
        vec![ColumnValue::Null, ColumnValue::Null],
        vec![ColumnValue::I64(i64::MIN), ColumnValue::I64(0), ColumnValue::I64(i64::MAX)],
        vec![ColumnValue::F64(f64::MIN), ColumnValue::F64(0.0), ColumnValue::F64(f64::MAX)],
        vec![ColumnValue::Bool(true), ColumnValue::Bool(false)],
        vec![ColumnValue::Str(String::new()), ColumnValue::Str("你好🎉".into())],
        vec![ColumnValue::Bytes(vec![]), ColumnValue::Bytes(vec![1, 2, 3, 255])],
        vec![ColumnValue::Json(br#"{"k":1}"#.to_vec())],
        vec![ColumnValue::I4(-8), ColumnValue::I4(7)],
        vec![ColumnValue::I8(-128), ColumnValue::I8(127)],
        vec![ColumnValue::I16(-32768), ColumnValue::I16(32767)],
        vec![ColumnValue::I32(i32::MIN), ColumnValue::I32(i32::MAX)],
        vec![ColumnValue::U8(0), ColumnValue::U8(255)],
        vec![ColumnValue::U16(65535)],
        vec![ColumnValue::U32(u32::MAX)],
        vec![ColumnValue::U64(u64::MAX)],
        vec![ColumnValue::F32(-2.5), ColumnValue::F32(3.5)],
        vec![ColumnValue::Date(0), ColumnValue::Date(i32::MAX)],
        vec![ColumnValue::Time(1), ColumnValue::Time(86_399_999_999_999)],
        vec![ColumnValue::Timestamp(1_700_000_000_000_000)],
        vec![ColumnValue::Decimal128(-12345678901234567890123456789, 8)],
        vec![ColumnValue::Uuid(0x12345678_9abc_def0_1111_2222_3333_4444)],
        vec![ColumnValue::IPv4(0xC0A80101), ColumnValue::IPv4(0)],
        vec![ColumnValue::IPv6(u128::MAX)],
        vec![ColumnValue::MacAddr(0x0011_2233_4455)],
        vec![ColumnValue::Point(116.397128, 39.916527)],
        vec![ColumnValue::Rect(0.0, 0.0, 100.5, 200.25)],
    ];
    for vals in cases {
        let block = ColumnBlock::from_values(vals.clone());
        let decoded = deserialize_column(&serialize_column(&block)).expect("decode");
        assert_eq!(decoded.len(), vals.len(), "{vals:?}");
        for (i, (s, d)) in vals.iter().zip(decoded.iter()).enumerate() {
            // Decimal128 scale 权威在 schema（读回占位 0），只比 i128 本体；其余逐值相等
            let same = match (s, d) {
                (ColumnValue::Decimal128(x, _), ColumnValue::Decimal128(y, _)) => x == y,
                _ => s == d,
            };
            assert!(same, "row #{i}: {s:?} -> {d:?}");
        }
    }

    // 归一化钉死：Xml→Str、Wkb→Bytes（Decimal128 读回 scale=0 占位）
    let block = ColumnBlock::from_values(vec![ColumnValue::Xml("<a/>".into())]);
    let d = deserialize_column(&serialize_column(&block)).unwrap();
    assert_eq!(d[0], ColumnValue::Str("<a/>".into()));
    let block = ColumnBlock::from_values(vec![ColumnValue::Wkb(vec![1, 0, 0, 0])]);
    let d = deserialize_column(&serialize_column(&block)).unwrap();
    assert_eq!(d[0], ColumnValue::Bytes(vec![1, 0, 0, 0]));
    let block = ColumnBlock::from_values(vec![ColumnValue::Decimal128(-1, 8)]);
    let d = deserialize_column(&serialize_column(&block)).unwrap();
    assert_eq!(d[0], ColumnValue::Decimal128(-1, 0), "scale 占位 0");
}

#[test]
fn codec_dirty_tag_and_byte_semantics() {
    // 未知 tag
    let err = deserialize_column(&[0xFC]).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("Unknown column value tag"));

    // Bool 非零字节 → true
    assert_eq!(deserialize_column(&[0x04, 0x07]).unwrap(), vec![ColumnValue::Bool(true)]);
    assert_eq!(deserialize_column(&[0x04, 0x00]).unwrap(), vec![ColumnValue::Bool(false)]);

    // lossy UTF-8 不 panic
    let back = deserialize_column(&[0x03, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE]).unwrap();
    match &back[0] {
        ColumnValue::Str(s) => assert_eq!(s.chars().count(), 2),
        other => panic!("{other:?}"),
    }
}

/// Xml/Wkb 专属 tag（0x1A/0x1B）序列化臂：唯一可达路径 = push 未 finalize。
#[test]
fn codec_xml_wkb_dedicated_tags_via_pending() {
    let mut col = ColumnBlock::new();
    col.push(ColumnValue::Xml("<a><b/></a>".into()));
    col.push(ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00]));
    let bytes = serialize_column(&col);
    assert!(bytes.contains(&0x1A), "Xml 专属 tag 必须落盘");
    assert!(bytes.contains(&0x1B), "Wkb 专属 tag 必须落盘");
    let back = deserialize_column(&bytes).unwrap();
    assert_eq!(back[0], ColumnValue::Xml("<a><b/></a>".into()), "Xml 专属 tag 保变体往返");
    assert_eq!(
        back[1],
        ColumnValue::Wkb(vec![0x01, 0x01, 0x00, 0x00, 0x00]),
        "Wkb 专属 tag 保变体往返"
    );
}

#[test]
fn codec_varchar_and_fixed_boundaries() {
    // 长度头不完整 / 长度声明越界 / 零长 payload
    assert_eq!(
        deserialize_column(&[0x03, 0x01, 0x00]).unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        deserialize_column(&[0x03, 0x05, 0x00, 0x00, 0x00]).unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    let back = deserialize_column(&[0x03, 0, 0, 0, 0, 0x11, 0, 0, 0, 0]).unwrap();
    assert_eq!(back[0], ColumnValue::Str(String::new()));
    assert_eq!(back[1], ColumnValue::Bytes(Vec::new()));

    // Point 第二坐标截断
    assert_eq!(
        deserialize_column(&[0x18, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );

    // I64 半截 payload
    let block = ColumnBlock::from_values(vec![ColumnValue::I64(42)]);
    let bytes = serialize_column(&block);
    assert_eq!(
        deserialize_column(&bytes[..5]).unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );

    // serialize_column_values 助手
    let vals: Vec<ColumnValue> = (0..50).map(|i| ColumnValue::I64(i * 7 - 3)).collect();
    let bytes = serialize_column_values(&vals);
    assert_eq!(deserialize_column(&bytes).unwrap(), vals);
    assert!(deserialize_column(&serialize_column_values(&[]))
        .unwrap()
        .is_empty());
}

/// CompressionLayer::engine_name 字面量锚（变异 ""/"xyzzy" 时失败）。
#[test]
fn compression_layer_engine_name_anchor() {
    use pks_bitcask::core::StorageCore;
    use pks_storage::pax_backend::core::PaxCore;
    use pks_storage::pipeline_core::compress::{CompressionLayer, NoopCompressor};
    let layer = CompressionLayer::new(Box::new(PaxCore::new()), Box::new(NoopCompressor));
    assert_eq!(layer.engine_name(), "compression_layer");
}

/// decode 分段守卫边界矩阵：每段错误消息钉死比较符语义（`>` 严格 / `+` 线性）。
/// - tlen=4 声明恰在末尾（pos+tlen==len）：tbl 段不应触发，错误落在 key 段
///   （杀 104 `>→>=` 与 104 `+→*`——变异后 8>6 或 2*4>6 都提前 Err "tbl"）；
/// - 表名+恰好 8 字节 key（pos+8==len）：key 段不触发，错误落在 op 段
///   （杀 109 `>→>=`）。
#[test]
fn wal_decode_guard_boundary_matrix() {
    use pks_storage::pax_backend::wal_codec::PaxWalEntry;

    // [tlen=4]["abcd"] 恰 6 字节：tlen 段 pos+tlen==len 不触发 → Err "key"
    let err = PaxWalEntry::decode(&[0x04, 0x00, b'a', b'b', b'c', b'd']).unwrap_err();
    assert!(err.to_string().contains("key"), "实际: {}", err);

    // [tlen=1]["t"][8B key 全零] 恰 11 字节：key 段 pos+8==len 不触发 → Err "op"
    let mut bytes = vec![0x01, 0x00, b't'];
    bytes.extend_from_slice(&0i64.to_le_bytes());
    let err = PaxWalEntry::decode(&bytes).unwrap_err();
    assert!(err.to_string().contains("op"), "实际: {}", err);
}

/// decode_fields 边界：num=0 恰好收尾（pos+2==len）→ Ok 空字段（杀 nfields `>=` 变异）。
#[test]
fn wal_decode_fields_zero_exact_end_ok() {
    use pks_storage::pax_backend::wal_codec::PaxWalEntry;
    let mut b = vec![];
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(b"t");
    b.extend_from_slice(&0i64.to_le_bytes());
    b.push(0x01);
    b.extend_from_slice(&0u16.to_le_bytes()); // num=0，帧到此恰好结束
    let back = PaxWalEntry::decode(&b).expect("num=0 恰好收尾应 Ok");
    match back.op {
        PaxWalOp::Insert(f) => assert!(f.is_empty()),
        other => panic!("{other:?}"),
    }
}

/// decode_fields nlen 段边界：nlen 声明恰好收尾 → 错误来自值段 "tag"（杀 nlen `>=`）。
#[test]
fn wal_decode_nlen_boundary_errors_at_value_stage() {
    use pks_storage::pax_backend::wal_codec::PaxWalEntry;
    let mut b = vec![];
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(b"t");
    b.extend_from_slice(&0i64.to_le_bytes());
    b.push(0x01);
    b.extend_from_slice(&1u16.to_le_bytes()); // num=1
    b.extend_from_slice(&0u16.to_le_bytes()); // nlen=0，帧到此恰好结束
    let err = PaxWalEntry::decode(&b).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("tag"), "实际: {msg}");
    assert!(!msg.contains("nlen"), "nlen 段不应触发: {msg}");
}

/// 线格式 tag 字节锚：数组落 0x05、对象落 0x06（杀 encode_value Array 臂删除变异——
/// 删除后数组误落 0x06，值虽可解但线格式破坏）。
#[test]
fn wal_array_object_wire_tags() {
    let e = PaxWalEntry {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Insert(fields(&[("a", serde_json::json!([1])), ("o", serde_json::json!({}))])),
    };
    let bytes = e.encode();
    let arr_tag = bytes[bytes.len() - 2 - 2 - 3]; // arr 在后：[0x05][len4][body...]—直接双扫
    let _ = arr_tag;
    assert!(bytes.windows(1).any(|w| w == [0x05]), "数组 tag 0x05 必须落盘");
    assert!(bytes.windows(1).any(|w| w == [0x06]), "对象 tag 0x06 必须落盘");
}

/// f64 值段半截：guard `pos+8 > len` 拒收 → UnexpectedEof "f64"（杀 `+→-` 变异——
/// 变异后 guard 失效，越界索引 panic = 测试失败 = caught）。
#[test]
fn wal_truncated_f64_payload_err() {
    use pks_storage::pax_backend::wal_codec::PaxWalEntry;
    let mut b = vec![];
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(b"t");
    b.extend_from_slice(&0i64.to_le_bytes());
    b.push(0x01);
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.push(b'v');
    b.push(0x03); // TAG_F64
    b.extend_from_slice(&[1.5f64.to_le_bytes()[0..4].to_vec(), vec![0u8; 0]].concat()); // 仅 4 字节
    let err = PaxWalEntry::decode(&b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
}

/// 变长段守卫深边界（杀 decode_value 字符串/数组段 `+→-`、`>→==/=>` 变异）：
/// - 字符串长度头半截 → UnexpectedEof（变异后 guard 失效 → 越界 panic = caught）；
/// - 字符串声明长度超出剩余 → UnexpectedEof（变异后 usize underflow panic = caught）；
/// - 数组长度头恰好收尾（pos+4==len）→ 错误落在 body 段 InvalidData（非 "len" Eof）；
/// - 数组声明长度超出剩余 → UnexpectedEof（同 underflow 契约）。
#[test]
fn wal_varlen_guard_deep_boundaries() {
    use pks_storage::pax_backend::wal_codec::PaxWalEntry;

    fn frame_with_value(value_bytes: &[u8]) -> Vec<u8> {
        let mut b = vec![];
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(b"t");
        b.extend_from_slice(&0i64.to_le_bytes());
        b.push(0x01);
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.push(b'v');
        b.extend_from_slice(value_bytes);
        b
    }

    // 字符串长度头只有 2 字节（pos+4 > len → Eof "len"；变异后 panic）
    let b = frame_with_value(&[0x04, 0x01, 0x00]);
    let err = PaxWalEntry::decode(&b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof, "str len 头半截");

    // 字符串声明 len=32 但体只有 2 字节（pos+len > len → Eof "str"；变异后 underflow panic）
    let b = frame_with_value(&[0x04, 32, 0, 0, 0, 0xAA, 0xBB]);
    let err = PaxWalEntry::decode(&b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof, "str 体超声明");

    // 数组长度头恰好收尾（pos+4==len）：len 段不触发 → body 空走 json 解析 → InvalidData
    let b = frame_with_value(&[0x05, 0, 0, 0, 0]);
    let err = PaxWalEntry::decode(&b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "空 body 走 json 解析错误");

    // 数组声明 len=32 但体只有 2 字节 → Eof "json"（变异后 underflow panic）
    let b = frame_with_value(&[0x05, 32, 0, 0, 0, 0x5B, 0x5D]);
    let err = PaxWalEntry::decode(&b).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof, "json 体超声明");
}
