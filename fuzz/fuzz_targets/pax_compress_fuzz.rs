//! Fuzz target: PAX 列压缩编解码（pax_compress）。
//!
//! 覆盖三个入口（磁盘列存压缩面）：
//! 1. `deserialize_column`——序列化列反序列化（含 MAX_DECOMPRESS_SIZE 守卫验证）
//! 2. `decode_column`——编码列解码（RLE/Delta/BitPack/Dictionary）
//! 3. 往返不变式：合法列 encode→decode 无损
//!
//! 运行：cargo +nightly fuzz run pax_compress_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::column_value::ColumnValue;
use pks_storage::pax_compress::{decode_column, deserialize_column, encode_column};

fuzz_target!(|data: &[u8]| {
    // Part 1: 畸形输入不 panic（三种解码器全部喂）
    let _ = deserialize_column(data);
    let _ = decode_column(data);

    // Part 2: 往返不变式——合法列 encode→decode 无损
    if data.len() >= 4 {
        let n = ((data[0] as usize) % 32) + 1;
        let kind = data[1] % 3;
        let values: Vec<ColumnValue> = (0..n)
            .map(|i| {
                let b = data.get((i + 2) % data.len()).copied().unwrap_or(0);
                match kind {
                    0 => ColumnValue::I64(i64::from(b) - 64),
                    1 => {
                        if b & 1 == 1 {
                            ColumnValue::Null
                        } else {
                            ColumnValue::I64(i as i64)
                        }
                    }
                    _ => ColumnValue::Str(format!("v{b}")),
                }
            })
            .collect();

        let encoded = encode_column(&values);
        let decoded = decode_column(&encoded).expect("合法列解码必须成功");
        assert_eq!(
            decoded.len(),
            values.len(),
            "往返行数不一致: {} vs {}",
            decoded.len(),
            values.len()
        );
        for (i, (d, o)) in decoded.iter().zip(values.iter()).enumerate() {
            assert_eq!(d, o, "第 {i} 个值往返不一致");
        }
    }
});
