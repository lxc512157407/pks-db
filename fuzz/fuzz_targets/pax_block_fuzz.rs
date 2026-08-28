//! Fuzz target: PAX 列存块二进制解码
//!
//! 模糊测试 `read_pax_block_from_slice` 的解码路径。
//! 目标：发现 malformed PAX 块导致的 panic / OOB / OOM。
//!
//! 往返不变式（语义正确性，非仅不崩）：
//! 1. 合法构造的 PaxBlock 经 write（write_pax_block_with，v3 CRC 帧）编码后，
//!    read 回来的 keys / deleted / row_count 必须逐元素相等；
//! 2. 每列按位比较 ColumnValue（get(i) 逐行 PartialEq）；
//! 3. v3 帧自带 CRC——encode(合法块) 必须通过 read_pax_block_v3_from_slice 校验。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run pax_block_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::column_value::ColumnValue;
use pks_storage::pax_backend::utils::{
    CompressionAlgo, read_pax_block_from_slice, read_pax_block_v3_from_slice,
    write_pax_block_with,
};
use pks_storage::pax_backend::PaxBlock;

fuzz_target!(|data: &[u8]| {
    // ── Part 1: malformed 输入必须不 panic（原不变式保留）──
    for num_columns in [1usize, 2, 4, 8, 16] {
        let _ = read_pax_block_from_slice(data, num_columns, None);
    }

    // ── Part 2: 往返不变式——合法块 encode→decode 无损 ──
    if data.len() < 8 {
        return;
    }
    let row_count = ((data[0] as usize) % 32) + 1; // 1..=32 行
    let num_columns = ((data[1] as usize) % 4) + 1; // 1..=4 列
    let seed = &data[2..];

    let mut keys: Vec<i64> = Vec::with_capacity(row_count);
    let mut deleted: Vec<bool> = Vec::with_capacity(row_count);
    for i in 0..row_count {
        let b0 = *seed.get(i % seed.len()).unwrap_or(&0);
        let b1 = *seed.get((i + 1) % seed.len()).unwrap_or(&0);
        keys.push(i64::from(b0) * 1000 + i as i64);
        deleted.push(b1 & 1 == 1);
    }

    let mut columns: Vec<pks_storage::columnar_store::ColumnBlock> =
        Vec::with_capacity(num_columns);
    for c in 0..num_columns {
        let kind = data[(c + 1) % data.len()] % 4;
        let values: Vec<ColumnValue> = (0..row_count)
            .map(|i| {
                let b = seed.get((i + c) % seed.len()).copied().unwrap_or(0);
                match kind {
                    0 => ColumnValue::I64(i64::from(b) - 128),
                    1 => ColumnValue::F64(f64::from(b) * 0.5),
                    2 => ColumnValue::Str(format!("s{b}_{c}")),
                    _ => {
                        if b & 1 == 1 {
                            ColumnValue::Null
                        } else {
                            ColumnValue::Bool(b & 2 == 2)
                        }
                    }
                }
            })
            .collect();
        columns.push(pks_storage::columnar_store::ColumnBlock::from_values(
            values,
        ));
    }

    let block = PaxBlock {
        keys: keys.clone(),
        columns,
        deleted: deleted.clone(),
        row_count,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };

    // encode→decode（v3 CRC 帧；LZ4 与 Raw 各验一遍）
    for algo in [CompressionAlgo::None, CompressionAlgo::Lz4] {
        let mut buf: Vec<u8> = Vec::new();
        write_pax_block_with(&mut buf, &block, algo).expect("内存写入不应失败");
        assert!(buf.len() > 4, "v3 帧至少含 CRC 前缀，实得 {} 字节", buf.len());

        // 不变式 A：CRC 校验必须通过（写侧算的 CRC 读侧必须认）
        let (decoded, consumed) =
            read_pax_block_v3_from_slice(&buf, num_columns, None).expect("v3 帧必须无损读回");

        assert_eq!(consumed, buf.len(), "v3 帧消费字节数应等于总长");
        assert_eq!(decoded.row_count, row_count, "row_count 往返不一致");
        assert_eq!(decoded.keys, keys, "keys 往返不一致");
        assert_eq!(decoded.deleted, deleted, "deleted 往返不一致");
        assert_eq!(decoded.columns.len(), num_columns, "列数往返不一致");
        // 不变式 B：每列逐行值相等（PartialEq 语义）
        for (ci, col) in decoded.columns.iter().enumerate() {
            let orig_vals: Vec<Option<ColumnValue>> =
                (0..row_count).map(|i| block.columns[ci].get(i)).collect();
            let dec_vals: Vec<Option<ColumnValue>> =
                (0..row_count).map(|i| col.get(i)).collect();
            assert_eq!(
                orig_vals, dec_vals,
                "列 {ci} 在 {algo:?} 下往返不一致"
            );
        }
    }
});
