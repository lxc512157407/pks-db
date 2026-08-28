//! PAX 列存块压缩往返 Proptest（pks-storage）。
//!
//! 被测：write_pax_block_with（v3 帧：CRC 前缀 + payload）×
//! read_pax_block_v3_from_slice（pax_io.rs / pax_io_read.rs）。
//! 注：write 产物是 v3 帧，必须配 v3 读器——v1 读器会把 CRC 当 row_count。
//!
//! 属性（随机 PaxBlock × 三种压缩算法）：
//! 1. None/Lz4/Zstd 编码后解码：keys / row_count / deleted 逐元素相等
//! 2. 每列值 round-trip 无损（ColumnValue PartialEq）
//! 3. v3 CRC 帧自洽：合法块编码后 v3 解码必成功（CRC 校验通过）
//! 4. 往返幂等：编码→解码→再编码→再解码，结果不变
//!
//! 与 pax_format_fuzz_tests（crate 级 format fuzz）互补：
//! fuzz 覆盖畸形输入崩溃面，proptest 覆盖语义往返不变式。

use pks_common::column_value::ColumnValue;
use pks_storage::pax_backend::{
    PaxBlock,
    utils::{CompressionAlgo, read_pax_block_from_slice, read_pax_block_v3_from_slice, write_pax_block_with},
};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;

/// 随机行：(key, {col0: v0, col1: v1, ...})——固定两列名，行内随机覆盖子集
fn arb_block() -> impl Strategy<Value = (PaxBlockWrap, Vec<String>)> {
    let field_names: Vec<String> = vec!["c0".to_string(), "c1".to_string()];
    let rows_strategy = proptest::collection::vec(
        (
            0i64..100,
            prop_oneof![
                Just(HashMap::<String, Value>::new()),
                Just(HashMap::from([("c0".to_string(), json!(1))])),
                Just(HashMap::from([
                    ("c0".to_string(), json!(2)),
                    ("c1".to_string(), json!(3)),
                ])),
            ],
        ),
        1..20,
    );
    rows_strategy.prop_map(move |rows| {
        let block = PaxBlock::rotate_from_rows(&rows, &field_names);
        (PaxBlockWrap(block), field_names.clone())
    })
}

/// 从 PaxBlock 提取可比较的快照（每列逐行取值）
fn block_snapshot(block: &PaxBlock) -> Vec<Vec<ColumnValue>> {
    block
        .columns
        .iter()
        .map(|col| (0..col.row_count).filter_map(|r| col.get(r)).collect())
        .collect()
}

/// PaxBlock 未实现 Debug，proptest 值类型要求 Debug--包一层。
#[derive(Clone)]
struct PaxBlockWrap(PaxBlock);
impl std::fmt::Debug for PaxBlockWrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PaxBlockWrap(rows={}, cols={})", self.0.row_count, self.0.columns.len())
    }
}

proptest! {
    /// 属性 1+2：None/Lz4/Zstd 编码→解码往返无损（keys + row_count + deleted + 列值）
    #[test]
    fn prop_pax_roundtrip_lossless((wrap, _field_names) in arb_block()) {
        let block = wrap.0;
        if block.row_count == 0 {
            return Ok(());
        }
        let original = block_snapshot(&block);

        for algo in [CompressionAlgo::None, CompressionAlgo::Lz4, CompressionAlgo::Zstd] {
            let mut buf = Vec::new();
            write_pax_block_with(&mut buf, &block, algo).expect("encode");

            let (decoded, _consumed) = read_pax_block_v3_from_slice(&buf, block.columns.len(), None)
                .expect("decode must succeed");
            prop_assert_eq!(&decoded.keys, &block.keys, "keys");
            prop_assert_eq!(decoded.row_count, block.row_count, "row_count");
            prop_assert_eq!(&decoded.deleted, &block.deleted, "deleted");
            prop_assert_eq!(&block_snapshot(&decoded), &original, "column values");
        }
    }

    /// 属性 3：v3 CRC 帧自洽——合法块编码后 v3 解码必成功（CRC 校验通过）
    #[test]
    fn prop_pax_v3_crc_valid((wrap, _field_names) in arb_block()) {
        let block = wrap.0;
        if block.row_count == 0 {
            return Ok(());
        }
        let mut buf = Vec::new();
        write_pax_block_with(&mut buf, &block, CompressionAlgo::Lz4).expect("encode v3");
        let (decoded, _consumed) = read_pax_block_v3_from_slice(&buf, block.columns.len(), None)
            .expect("v3 decode must succeed (CRC valid)");
        prop_assert_eq!(&decoded.keys, &block.keys);
        prop_assert_eq!(decoded.row_count, block.row_count);
    }

    /// 属性 4：往返幂等——编码→解码→再编码→再解码，结果不变
    #[test]
    fn prop_pax_roundtrip_idempotent((wrap, _field_names) in arb_block()) {
        let block = wrap.0;
        if block.row_count == 0 {
            return Ok(());
        }
        let mut buf1 = Vec::new();
        write_pax_block_with(&mut buf1, &block, CompressionAlgo::Zstd).expect("encode #1");
        let (d1, _) = read_pax_block_v3_from_slice(&buf1, block.columns.len(), None).expect("decode #1");

        let mut buf2 = Vec::new();
        write_pax_block_with(&mut buf2, &d1, CompressionAlgo::Zstd).expect("encode #2");
        let (d2, _) = read_pax_block_v3_from_slice(&buf2, block.columns.len(), None).expect("decode #2");

        prop_assert_eq!(&d2.keys, &block.keys, "keys 幂等");
        prop_assert_eq!(d2.row_count, block.row_count, "row_count 幂等");
        prop_assert_eq!(&d2.deleted, &block.deleted, "deleted 幂等");
        prop_assert_eq!(block_snapshot(&d2), block_snapshot(&block), "列值 幂等");
    }
}
