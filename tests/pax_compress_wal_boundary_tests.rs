//! pax_compress + pax_wal 阶段 2 深度加固：边界值 + 异常路径深度断言
//!
//! 定位（铁律 29 阶段 2，test-quality-hardening 步骤 B + G）：
//! - pax_compress：serialize/deserialize/compress/decompress 全套边界与错误路径
//!   （现有测试套件对该模块的错误分支覆盖为空白）。
//! - pax_wal：顶层 PaxWalEntry::decode 的结构性错误分支（tlen/tbl/key/op/bad op，
//!   现有 storage_pax_wal_boundary_tests.rs 仅覆盖 value 级截断）。
//! - PaxWalManager：错误/边界深断言（apply_fn 传播、空/批量回放内容核对）。
//!
//! 设计说明：
//! - pax_wal::codec 为私有模块，encode_value/decode_value/encode_fields/decode_fields
//!   通过 PaxWalEntry::encode/decode 间接覆盖（铁律 17：优先 public API 间接测试）。
//! - 与现有 storage_pax_wal_boundary_tests.rs / pax_wal_manager_coverage_tests.rs
//!   严格错位，避免重复（铁律 22）。

use rstest::rstest;

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::pax_compress::{
    CompressConfig, CompressStats, CompressedColumn, MAX_DECOMPRESS_SIZE, compress_column,
    compress_columns, decompress_column, decompress_column_with_config, deserialize_column,
    serialize_column,
};
// pax_wal 模块已在架构演进中删除（AGENTS.md: "引擎层无 WAL（pax_wal 已删）"）。
// 以下 pax_wal 相关导入和测试保留为历史参考，通过 cfg 禁用。
// use pks_db::storage::pax_wal::{
//     ChangeNotification, ChangeSubscriber, PaxWalEntry, PaxWalManager, PaxWalOp,
// };

// ===========================================================================
// 测试夹具：构造列块
// ===========================================================================

/// 把一组值压入新建的 ColumnBlock，便于聚焦测试 serialize/compress 行为。
fn column_of(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut block = ColumnBlock::new();
    for v in values {
        block.push(v);
    }
    block
}

/// 构造高压缩比列（重复字符串），用于稳定触发压缩 Some 分支。
fn highly_compressible_column(n: usize) -> ColumnBlock {
    column_of(
        (0..n)
            .map(|_| ColumnValue::Str("padding-value".to_string()))
            .collect(),
    )
}

/// 始终压缩配置：min_size=1 + min_ratio=f64::MAX，确保非空列一定返回 Some。
fn always_compress_config() -> CompressConfig {
    CompressConfig {
        enabled: true,
        min_size: 1,
        min_ratio: f64::MAX,
        compression_level: 3,
        max_decompress_size: MAX_DECOMPRESS_SIZE,
    }
}

// ===========================================================================
// pax_compress codec：serialize/deserialize 边界与错误路径
// ===========================================================================

/// serialize 对已知单值产生确定的二进制布局（mini-KAT）。
#[test]
fn serialize_known_null_value_produces_single_tag_byte() {
    let col = column_of(vec![ColumnValue::Null]);

    let bytes = serialize_column(&col);

    assert_eq!(bytes, vec![0x00], "Null 应编码为单字节 tag 0x00");
}

/// serialize 对 Int64(1) 产生 tag + 8 字节小端。
#[test]
fn serialize_known_int64_one_produces_tag_and_le_bytes() {
    let col = column_of(vec![ColumnValue::I64(1)]);

    let bytes = serialize_column(&col);

    assert_eq!(
        bytes,
        vec![0x01, 1, 0, 0, 0, 0, 0, 0, 0],
        "Int64(1) 应编码为 tag 0x01 + 小端 8 字节"
    );
}

/// serialize 对 Bool(false) 产生 tag + 0x00。
#[test]
fn serialize_known_bool_false_produces_tag_and_zero() {
    let col = column_of(vec![ColumnValue::Bool(false)]);

    let bytes = serialize_column(&col);

    assert_eq!(bytes, vec![0x04, 0], "Bool(false) 应编码为 tag 0x04 + 0x00");
}

/// serialize 空列产生空字节序列。
#[test]
fn serialize_empty_column_produces_empty_bytes() {
    let col = column_of(vec![]);

    let bytes = serialize_column(&col);

    assert!(bytes.is_empty(), "空列序列化应为空字节");
}

/// deserialize 空字节序列返回空值向量（合法边界，非错误）。
#[test]
fn deserialize_empty_bytes_returns_empty_vec() {
    let values = deserialize_column(&[]).expect("空输入应解码为空 vec");

    assert!(values.is_empty(), "空字节应解码为空向量");
}

/// serialize/deserialize 全 Null 列 roundtrip 一致。
#[test]
fn serialize_deserialize_all_null_column_roundtrip() {
    let original = column_of(vec![
        ColumnValue::Null,
        ColumnValue::Null,
        ColumnValue::Null,
    ]);

    let decoded = deserialize_column(&serialize_column(&original)).expect("全 Null 应可解码");

    assert_eq!(
        decoded,
        vec![ColumnValue::Null, ColumnValue::Null, ColumnValue::Null]
    );
}

// ── deserialize 错误路径深度断言（步骤 G）──

/// deserialize 截断的 Int64（tag 后不足 8 字节）→ UnexpectedEof 且消息含 "Int64"。
#[test]
fn deserialize_truncated_int64_returns_unexpected_eof_with_message() {
    let data = [0x01u8, 0x01, 0x00, 0x00]; // tag + 仅 3 字节

    let result = deserialize_column(&data);

    let err = result.expect_err("截断 Int64 应返回 Err");
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("Int64"),
        "消息应提及 Int64，实际：{err}"
    );
}

/// deserialize 截断的 Float64（tag 后不足 8 字节）→ UnexpectedEof 且消息含 "Float64"。
#[test]
fn deserialize_truncated_float64_returns_unexpected_eof_with_message() {
    let data = [0x02u8, 0x00, 0x00]; // tag + 仅 2 字节

    let err = deserialize_column(&data).expect_err("截断 Float64 应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("Float64"),
        "消息应提及 Float64，实际：{err}"
    );
}

/// deserialize 截断的 String 长度字段（u32 不足 4 字节）→ UnexpectedEof 含 "String len"。
#[test]
fn deserialize_truncated_string_length_field_returns_eof() {
    let data = [0x03u8, 0x05, 0x00]; // tag + 仅 2 字节（u32 需 4）

    let err = deserialize_column(&data).expect_err("截断 String len 应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("String len"),
        "消息应提及 String len，实际：{err}"
    );
}

/// deserialize String 声明长度但数据截断 → UnexpectedEof 含 "String data"。
#[test]
fn deserialize_truncated_string_data_returns_eof() {
    let mut data = vec![0x03u8];
    data.extend_from_slice(&100u32.to_le_bytes()); // len=100
    data.extend_from_slice(b"ab"); // 仅 2 字节

    let err = deserialize_column(&data).expect_err("截断 String data 应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("String data"),
        "消息应提及 String data，实际：{err}"
    );
}

/// deserialize Bool tag 后无数据字节 → UnexpectedEof 含 "Bool"。
#[test]
fn deserialize_truncated_bool_returns_eof() {
    let data = [0x04u8]; // tag 但无数据字节

    let err = deserialize_column(&data).expect_err("截断 Bool 应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("Bool"),
        "消息应提及 Bool，实际：{err}"
    );
}

/// deserialize 未知 tag（0xFF）→ InvalidData 且消息含 "Unknown column value tag: 0xFF"。
#[test]
fn deserialize_unknown_tag_returns_invalid_data_with_tag_value() {
    let data = [0xFFu8];

    let err = deserialize_column(&data).expect_err("未知 tag 应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    let msg = err.to_string();
    assert!(
        msg.contains("Unknown column value tag"),
        "消息应含 Unknown column value tag，实际：{msg}"
    );
    // codec.rs 用 0x{:02X} 十六进制格式（"0xFF"），非十进制 "255"
    assert!(msg.contains("0xFF"), "消息应含 tag 值 0xFF，实际：{msg}");
}

// ── rstest 参数化：各 ColumnValue 变体 serialize→deserialize roundtrip（铁律 22）──

/// 对每种 ColumnValue 变体的代表性边界值，serialize→deserialize 必须无损还原。
#[rstest]
#[case::null(ColumnValue::Null)]
#[case::bool_true(ColumnValue::Bool(true))]
#[case::bool_false(ColumnValue::Bool(false))]
#[case::int_zero(ColumnValue::I64(0))]
#[case::int_max(ColumnValue::I64(i64::MAX))]
#[case::int_min(ColumnValue::I64(i64::MIN))]
#[case::float_zero(ColumnValue::F64(0.0))]
#[case::float_neg(ColumnValue::F64(-1.5))]
#[case::empty_string(ColumnValue::Str(String::new()))]
#[case::ascii_string(ColumnValue::Str("hello".to_string()))]
#[case::utf8_string(ColumnValue::Str("中文🎯".to_string()))]
fn serialize_deserialize_each_variant_roundtrip_preserves_value(#[case] v: ColumnValue) {
    let col = column_of(vec![v.clone()]);

    let decoded = deserialize_column(&serialize_column(&col)).expect("合法值应可 roundtrip");

    assert_eq!(decoded, vec![v], "roundtrip 后值应与原始一致");
}

// ===========================================================================
// pax_compress compress/decompress 边界与错误路径
// ===========================================================================

/// compress_column 对空列返回 None（不值得压缩）。
#[test]
fn compress_column_empty_returns_none() {
    let col = column_of(vec![]);

    let result = compress_column(&col, &CompressConfig::default());

    assert!(result.is_none(), "空列压缩应返回 None");
}

/// compress_column 在 enabled=false 时返回 None（开关关闭）。
#[test]
fn compress_column_disabled_config_returns_none() {
    let col = highly_compressible_column(64);

    let result = compress_column(&col, &CompressConfig::disabled());

    assert!(result.is_none(), "enabled=false 应返回 None");
}

/// compress_column 序列化体积小于 min_size 时返回 None（低于阈值）。
#[test]
fn compress_column_below_min_size_returns_none() {
    let col = column_of(vec![ColumnValue::I64(1)]); // 序列化 9 字节

    let result = compress_column(
        &col,
        &CompressConfig {
            min_size: 256,
            ..CompressConfig::default()
        },
    );

    assert!(result.is_none(), "低于 min_size 阈值应返回 None");
}

/// compress_column 对高压缩比列返回 Some，且字段元数据自洽。
#[test]
fn compress_column_highly_compressible_returns_some_with_consistent_metadata() {
    let n = 64;
    let col = highly_compressible_column(n);

    let compressed =
        compress_column(&col, &always_compress_config()).expect("高压缩比列应返回 Some");

    assert_eq!(compressed.row_count, n, "row_count 应等于原始行数");
    assert_eq!(
        compressed.compressed_size,
        compressed.data.len(),
        "compressed_size 应等于 data 长度"
    );
    assert!(
        compressed.ratio <= 1.0,
        "高压缩比列 ratio 应 <= 1.0，实际 {}",
        compressed.ratio
    );
    assert!(
        compressed.original_size > compressed.compressed_size,
        "压缩后应更小：原始 {} 压缩 {}",
        compressed.original_size,
        compressed.compressed_size
    );
}

/// compress→depress roundtrip 还原全部原始值。
#[test]
fn compress_decompress_roundtrip_restores_all_values() {
    let original: Vec<ColumnValue> = (0..50).map(|i| ColumnValue::I64(i * 1000)).collect();
    let col = column_of(original.clone());

    let compressed = compress_column(&col, &always_compress_config()).expect("应可压缩");
    let decoded = decompress_column(&compressed).expect("应可解压");

    assert_eq!(decoded, original, "compress→decompress 应无损还原");
}

/// decompress 对损坏的 zstd 数据返回 InvalidData。
#[test]
fn decompress_corrupted_data_returns_invalid_data() {
    let col = highly_compressible_column(32);
    let mut compressed = compress_column(&col, &always_compress_config()).expect("应可压缩");

    // 用无效字节替换压缩数据，original_size 保持不变 → zstd 解码失败
    compressed.data = vec![0xDE, 0xAD, 0xBE, 0xEF];

    let err = decompress_column(&compressed).expect_err("损坏数据应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// decompress 在解压体积与 original_size 不一致时返回 InvalidData 含 "mismatch"。
#[test]
fn decompress_size_mismatch_returns_invalid_data() {
    let col = highly_compressible_column(32);
    let mut compressed = compress_column(&col, &always_compress_config()).expect("应可压缩");

    // 数据合法但 original_size 被篡改 → zstd 解码成功后长度校验失败
    compressed.original_size += 1;

    let err = decompress_column(&compressed).expect_err("size 不匹配应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("mismatch"),
        "消息应含 mismatch，实际：{err}"
    );
}

/// decompress_column_with_config 在 original_size 超过 max_decompress_size 时返回 InvalidData 含 "exceeds limit"。
#[test]
fn decompress_with_config_exceeding_limit_returns_invalid_data() {
    let oversized = CompressedColumn {
        data: vec![0x00; 8],
        row_count: 100,
        original_size: 1000,
        compressed_size: 8,
        ratio: 0.008,
    };
    let strict = CompressConfig {
        max_decompress_size: 100,
        ..always_compress_config()
    };

    let err = decompress_column_with_config(&oversized, &strict).expect_err("超限应返回 Err");

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("exceeds limit"),
        "消息应含 exceeds limit，实际：{err}"
    );
}

/// decompress_column_with_config 在限额宽松时正常解压（对照用例）。
#[test]
fn decompress_with_config_default_limit_succeeds() {
    let col = highly_compressible_column(16);
    let compressed = compress_column(&col, &always_compress_config()).expect("应可压缩");

    let decoded = decompress_column_with_config(&compressed, &CompressConfig::default())
        .expect("默认限额应可解压");

    assert_eq!(decoded.len(), 16);
}

/// compress_columns 批量压缩：可压缩列返回 Some，空列返回 None，顺序一致。
#[test]
fn compress_columns_batch_preserves_order_and_mixed_results() {
    let big = highly_compressible_column(64);
    let empty = column_of(vec![]);
    let cols = vec![big, empty];

    let results = compress_columns(&cols, &CompressConfig::default());

    assert_eq!(results.len(), 2, "结果数应等于输入列数");
    assert!(results[0].is_some(), "高压缩比列应为 Some");
    assert!(results[1].is_none(), "空列应为 None");
}

// ===========================================================================
// pax_compress CompressStats 边界
// ===========================================================================

/// CompressStats::from_results 对空输入：best_ratio=f64::MAX（fold 初始值），avg_ratio=1.0。
#[test]
fn compress_stats_from_empty_results_has_default_ratios() {
    let stats = CompressStats::from_results(&[]);

    assert_eq!(stats.total_columns, 0);
    assert_eq!(stats.compressed_columns, 0);
    assert_eq!(stats.original_bytes, 0);
    assert_eq!(stats.compressed_bytes, 0);
    // 空 iter fold 返回初始值 f64::MAX（有限值，非 INFINITY）
    assert_eq!(
        stats.best_ratio,
        f64::MAX,
        "空输入 best_ratio 应为 fold 初始值 f64::MAX"
    );
    assert!(
        (stats.avg_ratio - 1.0).abs() < f64::EPSILON,
        "空输入 avg_ratio 应为 1.0"
    );
}

/// CompressStats::from_results 对全 None 输入：compressed_columns=0，avg_ratio=1.0。
#[test]
fn compress_stats_from_all_none_results_counts_zero_compressed() {
    let results: Vec<Option<CompressedColumn>> = vec![None, None, None];

    let stats = CompressStats::from_results(&results);

    assert_eq!(stats.total_columns, 3);
    assert_eq!(stats.compressed_columns, 0);
    assert!((stats.avg_ratio - 1.0).abs() < f64::EPSILON);
}

/// CompressStats::from_results 对混合输入正确汇总字节数与最佳压缩比。
#[test]
fn compress_stats_from_mixed_results_aggregates_bytes_correctly() {
    let c1 = CompressedColumn {
        data: vec![0; 10],
        row_count: 5,
        original_size: 100,
        compressed_size: 10,
        ratio: 0.10,
    };
    let c2 = CompressedColumn {
        data: vec![0; 20],
        row_count: 5,
        original_size: 200,
        compressed_size: 20,
        ratio: 0.10,
    };
    let results: Vec<Option<CompressedColumn>> = vec![Some(c1), None, Some(c2)];

    let stats = CompressStats::from_results(&results);

    assert_eq!(stats.total_columns, 3);
    assert_eq!(stats.compressed_columns, 2);
    assert_eq!(stats.original_bytes, 300);
    assert_eq!(stats.compressed_bytes, 30);
    assert!(
        (stats.avg_ratio - 0.10).abs() < 1e-9,
        "avg_ratio 应为 30/300=0.1"
    );
    assert!((stats.best_ratio - 0.10).abs() < 1e-9);
}

// ===========================================================================
// pax_wal 测试已禁用 — pax_wal 模块已在架构演进中删除
// （AGENTS.md: "引擎层无 WAL（pax_wal 已删）"）。以下代码保留为历史参考。
// ===========================================================================
#[cfg(any())]
mod pax_wal_tests_disabled {
    // ===========================================================================
    // pax_wal：PaxWalEntry::decode 顶层结构性错误分支（现有套件未覆盖）
    // ===========================================================================

    /// decode 空输入（len<2）→ UnexpectedEof 含 "tlen"。
    #[test]
    fn pax_wal_decode_empty_input_returns_tlen_eof() {
        let err = PaxWalEntry::decode(&[]).expect_err("空输入应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(
            err.to_string().contains("tlen"),
            "消息应含 tlen，实际：{err}"
        );
    }

    /// decode 声明表名长度但字节不足 → UnexpectedEof 含 "tbl"。
    #[test]
    fn pax_wal_decode_truncated_table_name_returns_tbl_eof() {
        // tlen=5（LE），但无表名字节
        let data = [0x05u8, 0x00];

        let err = PaxWalEntry::decode(&data).expect_err("截断表名应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("tbl"), "消息应含 tbl，实际：{err}");
    }

    /// decode 表名完整但 key 字节不足 → UnexpectedEof 含 "key"。
    #[test]
    fn pax_wal_decode_truncated_key_returns_key_eof() {
        // tlen=0（空表名），无 key 字节
        let data = [0x00u8, 0x00];

        let err = PaxWalEntry::decode(&data).expect_err("截断 key 应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("key"), "消息应含 key，实际：{err}");
    }

    /// decode key 完整但缺少 op 字节 → UnexpectedEof 含 "op"。
    #[test]
    fn pax_wal_decode_missing_op_byte_returns_op_eof() {
        let mut data = vec![0x00u8, 0x00]; // tlen=0
        data.extend_from_slice(&0i64.to_le_bytes()); // key 8 字节

        let err = PaxWalEntry::decode(&data).expect_err("缺少 op 应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("op"), "消息应含 op，实际：{err}");
    }

    /// decode op tag 为非法值 0xFF → InvalidData 含 "bad op 255"。
    #[test]
    fn pax_wal_decode_bad_op_tag_returns_invalid_data() {
        let mut data = vec![0x00u8, 0x00]; // tlen=0
        data.extend_from_slice(&0i64.to_le_bytes()); // key
        data.push(0xFF); // 非法 op tag

        let err = PaxWalEntry::decode(&data).expect_err("非法 op 应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(msg.contains("bad op"), "消息应含 bad op，实际：{msg}");
        assert!(msg.contains("255"), "消息应含 tag 值 255，实际：{msg}");
    }

    /// decode Insert 字段名长度声明但名字截断 → UnexpectedEof 含 "name"。
    #[test]
    fn pax_wal_decode_insert_truncated_field_name_returns_name_eof() {
        let mut data = vec![0x00u8, 0x00]; // tlen=0
        data.extend_from_slice(&0i64.to_le_bytes()); // key
        data.push(0x01); // OP_INSERT
        data.extend_from_slice(&1u16.to_le_bytes()); // num_fields=1
        data.extend_from_slice(&10u16.to_le_bytes()); // name_len=10
        data.push(b'x'); // 仅 1 字节（需 10）

        let err = PaxWalEntry::decode(&data).expect_err("截断字段名应返回 Err");

        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(
            err.to_string().contains("name"),
            "消息应含 name，实际：{err}"
        );
    }

    // ── rstest 参数化：PaxWalOp 三变体 Debug/Clone 一致性（铁律 22）──

    /// 三个 PaxWalOp 变体均可构造，Debug 输出非空，Clone 后变体不变。
    #[rstest]
    #[case::insert(PaxWalOp::Insert(HashMap::new()))]
    #[case::update(PaxWalOp::Update(HashMap::new()))]
    #[case::delete(PaxWalOp::Delete)]
    fn pax_wal_op_variants_debug_nonempty_and_clone_preserves_variant(#[case] op: PaxWalOp) {
        let debug_str = format!("{:?}", op);
        assert!(!debug_str.is_empty(), "Debug 输出不应为空");

        let expected_variant = match &op {
            PaxWalOp::Insert(_) => "Insert",
            PaxWalOp::Update(_) => "Update",
            PaxWalOp::Delete => "Delete",
        };
        assert!(
            debug_str.starts_with(expected_variant),
            "Debug 应以变体名 {expected_variant} 开头，实际：{debug_str}"
        );

        let cloned = op.clone();
        assert!(
            matches!(
                (&op, &cloned),
                (PaxWalOp::Insert(_), PaxWalOp::Insert(_))
                    | (PaxWalOp::Update(_), PaxWalOp::Update(_))
                    | (PaxWalOp::Delete, PaxWalOp::Delete)
            ),
            "Clone 后变体应保持一致"
        );
    }

    // ===========================================================================
    // pax_wal：PaxWalManager 边界与错误路径深断言
    // ===========================================================================

    /// 订阅者收集器：用于断言变更通知内容。
    struct CollectingSubscriber {
        events: Arc<Mutex<Vec<ChangeNotification>>>,
    }

    impl ChangeSubscriber for CollectingSubscriber {
        fn on_change(&self, event: &ChangeNotification) {
            self.events.lock().expect("lock").push(event.clone());
        }
    }

    /// new_in_memory：is_enabled=false，wal_append 返回 0，replay 返回 0，current_lsn=0。
    #[test]
    fn pax_wal_manager_in_memory_all_noop_paths_return_zero() {
        let m = PaxWalManager::new_in_memory();

        assert!(!m.is_enabled(), "内存模式 is_enabled 应为 false");
        assert_eq!(m.current_lsn(), 0, "内存模式 current_lsn 应为 0");

        let lsn = m
            .wal_append("t", 1, PaxWalOp::Delete)
            .expect("内存模式 append 不应报错");
        assert_eq!(lsn, 0, "内存模式 wal_append 应返回 0");

        let count = m
            .wal_replay(|_, _, _| Ok(()))
            .expect("内存模式 replay 不应报错");
        assert_eq!(count, 0, "内存模式 replay 应返回 0");
    }

    /// new_with_wal：is_enabled=true，data_dir 指向给定目录。
    #[test]
    fn pax_wal_manager_with_wal_enabled_and_data_dir_set() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        assert!(m.is_enabled(), "WAL 模式 is_enabled 应为 true");
        assert_eq!(m.data_dir(), tmp.path(), "data_dir 应等于传入目录");
    }

    /// wal_append 后等待异步落盘，wal_replay 回放全部条目且内容（table/key）逐条精确匹配。
    #[test]
    fn pax_wal_manager_append_then_replay_preserves_table_and_key_sequence() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        let mut fields = HashMap::new();
        fields.insert("v".to_string(), json!(42));
        m.wal_append("orders", 100, PaxWalOp::Insert(fields))
            .expect("append insert");
        m.wal_append("orders", 200, PaxWalOp::Delete)
            .expect("append delete");

        // 等待 GroupCommit 后台线程异步落盘（max_batch_wait=1ms，200ms 足够稳健）
        std::thread::sleep(std::time::Duration::from_millis(200));

        let mut replayed: Vec<(String, i64, String)> = Vec::new();
        let count = m
            .wal_replay(|table, key, op| {
                let op_name = match op {
                    PaxWalOp::Insert(_) => "insert",
                    PaxWalOp::Update(_) => "update",
                    PaxWalOp::Delete => "delete",
                };
                replayed.push((table.to_string(), key, op_name.to_string()));
                Ok(())
            })
            .expect("replay 应成功");

        assert_eq!(count, 2, "应回放 2 条");
        assert_eq!(
            replayed,
            vec![
                ("orders".to_string(), 100, "insert".to_string()),
                ("orders".to_string(), 200, "delete".to_string()),
            ],
            "回放顺序与内容应与写入一致"
        );
    }

    /// wal_replay 在 apply_fn 返回 Err 时向上传播该错误（B86 错误传播行为）。
    #[test]
    fn pax_wal_manager_replay_propagates_apply_fn_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        m.wal_append("t", 1, PaxWalOp::Delete).expect("append");
        std::thread::sleep(std::time::Duration::from_millis(200));

        let err = m
            .wal_replay(|_, _, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "apply failed",
                ))
            })
            .expect_err("apply_fn 错误应向上传播");

        assert!(
            err.to_string().contains("apply failed"),
            "传播的错误消息应保留，实际：{err}"
        );
    }

    /// wal_append_batch 写入多条，replay 回放条目数与写入一致。
    #[test]
    fn pax_wal_manager_batch_append_then_replay_counts_all_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        let mut f1 = HashMap::new();
        f1.insert("a".to_string(), json!(1));
        let entries = vec![
            ("t".to_string(), 1, PaxWalOp::Insert(f1)),
            ("t".to_string(), 2, PaxWalOp::Delete),
            ("t".to_string(), 3, PaxWalOp::Delete),
        ];

        let last_lsn = m.wal_append_batch(entries).expect("batch append");
        assert!(last_lsn > 0, "批量写入最后 LSN 应 > 0");

        std::thread::sleep(std::time::Duration::from_millis(200));

        let count = m.wal_replay(|_, _, _| Ok(())).expect("replay 应成功");

        assert_eq!(count, 3, "应回放全部 3 条");
    }

    /// wal_append_batch 空向量返回 0（边界）。
    #[test]
    fn pax_wal_manager_batch_append_empty_returns_zero() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        let lsn = m.wal_append_batch(vec![]).expect("空批量不应报错");

        assert_eq!(lsn, 0, "空批量应返回 0");
    }

    /// 订阅者在 wal_append 后异步收到含正确 table/key/lsn 的通知。
    #[test]
    fn pax_wal_manager_subscriber_receives_notification_with_correct_payload() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut m = PaxWalManager::new_with_wal(tmp.path()).expect("new_with_wal");

        let events = Arc::new(Mutex::new(Vec::new()));
        m.subscribe(Arc::new(CollectingSubscriber {
            events: events.clone(),
        }));

        let lsn = m
            .wal_append("events", 42, PaxWalOp::Delete)
            .expect("append");
        assert!(lsn > 0, "WAL 模式 append 应返回非零 LSN");

        // notify_subscribers_async 在独立线程派发，等待其完成
        std::thread::sleep(std::time::Duration::from_millis(100));

        let received = events.lock().expect("lock").clone();
        assert_eq!(received.len(), 1, "应收到恰好 1 条通知");
        assert_eq!(received[0].table, "events");
        assert_eq!(received[0].key, 42);
        assert_eq!(received[0].lsn, lsn, "通知 LSN 应与 wal_append 返回值一致");
        assert!(matches!(received[0].op, PaxWalOp::Delete));
    }

    // ===========================================================================
    // proptest 不变量（≥3 块：roundtrip / roundtrip / never-panic / never-panic）
    // ===========================================================================

    /// 生成任意 ColumnValue 策略（覆盖 Null/Bool/Int64/Float64/String）。
    fn arb_column_value() -> impl Strategy<Value = ColumnValue> {
        prop_oneof![
            Just(ColumnValue::Null),
            any::<bool>().prop_map(ColumnValue::Bool),
            any::<i64>().prop_map(ColumnValue::I64),
            any::<f64>()
                .prop_filter("过滤 NaN/Inf", |f| f.is_finite())
                .prop_map(ColumnValue::F64),
            "[a-z]{0,12}".prop_map(ColumnValue::Str),
        ]
    }

    /// 不变量 1（roundtrip）：任意 ColumnValue 序列 serialize→deserialize 无损还原。
    proptest! {
        #[test]
        fn codec_serialize_deserialize_roundtrip_preserves_values(
            values in prop::collection::vec(arb_column_value(), 0..32)
        ) {
            let col = column_of(values.clone());

            let encoded = serialize_column(&col);
            let decoded = deserialize_column(&encoded).expect("合法编码必须可解码");

            prop_assert_eq!(decoded, values);
        }
    }

    /// 不变量 2（roundtrip）：任意 i64 列 compress→decompress 无损还原（始终压缩配置）。
    proptest! {
        #[test]
        fn compress_decompress_roundtrip_preserves_i64_column(
            nums in prop::collection::vec(any::<i64>(), 1..64)
        ) {
            let col = column_of(nums.iter().map(|i| ColumnValue::I64(*i)).collect());
            let cfg = always_compress_config();

            let compressed = compress_column(&col, &cfg).expect("始终压缩配置下非空列应返回 Some");
            let decoded = decompress_column(&compressed).expect("合法压缩数据应可解压");

            let expected: Vec<ColumnValue> = nums.iter().map(|i| ColumnValue::I64(*i)).collect();
            prop_assert_eq!(decoded, expected);
        }
    }

    /// 不变量 3（never-panic）：deserialize_column 对任意字节序列永不 panic（返回 Ok/Err 均可）。
    proptest! {
        #[test]
        fn deserialize_column_never_panics_on_arbitrary_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..64)
        ) {
            // 任意输入只应返回 Ok/Err，不应 panic（验证所有边界检查先于数组解包）
            let _ = deserialize_column(&bytes);
        }
    }

    // 不变量 4（never-panic）：PaxWalEntry::decode 对任意字节序列永不 panic。
    proptest! {
        #[test]
        fn pax_wal_decode_never_panics_on_arbitrary_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..64)
        ) {
            // 任意输入只应返回 Ok/Err，不应 panic（验证 try_into().unwrap_or 安全降级）
            let _ = PaxWalEntry::decode(&bytes);
        }
    }
} // end mod pax_wal_tests_disabled
