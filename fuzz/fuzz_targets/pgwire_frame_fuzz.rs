//! Fuzz target: PG wire 协议帧处理
//!
//! 覆盖协议面：handlers.rs 暴露的纯函数（Bind 参数代入路径）。
//! - `count_placeholders`：占位符计数（防溢出）
//! - `substitute_placeholders`：文本/二进制参数代入
//! - `decode_binary_literal`：二进制参数解码（防 i64::MIN panic）
//!
//! 不变式：任意畸形字节输入不能导致 panic（返回值 Err 或 安全的默认行为）。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run pgwire_frame_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_pgwire::pgwire::handlers::{count_placeholders, decode_binary_literal, substitute_placeholders};

fuzz_target!(|data: &[u8]| {
    // Part 1: count_placeholders 畸形输入
    // 生成畸形 SQL：混合任意字节（包含非 ASCII、边界符、恶意数字）
    if let Ok(sql) = std::str::from_utf8(data) {
        // 超长字符串会触发 MAX_PLACEHOLDERS 防御
        let _ = count_placeholders(&sql);
    }

    // Part 2: substitute_placeholders 畸形参数
    // 用 data 生成占位符 SQL + 参数列表
    if data.len() >= 4 {
        let num_params = (data.len() / 4).min(10);
        // 生成 SQL: SELECT * FROM t WHERE a = $1 AND b = $2 ...
        let mut sql_parts = vec!["SELECT * FROM t WHERE 1=1".to_string()];
        for i in 1..=num_params {
            sql_parts.push(format!(" AND c{} = ${}", i, i));
        }
        let sql = sql_parts.join("");

        // 用 data 切片生成参数
        let params: Vec<Option<bytes::Bytes>> = data
            .chunks(4)
            .take(num_params)
            .map(|chunk| {
                if chunk.is_empty() {
                    None // NULL 参数
                } else {
                    Some(bytes::Bytes::copy_from_slice(chunk))
                }
            })
            .collect();

        // 文本模式
        let _ = substitute_placeholders(&sql, &params, false);
        // 二进制模式
        let _ = substitute_placeholders(&sql, &params, true);
    }

    // Part 3: decode_binary_literal 畸形字节
    // 覆盖所有长度（0~16）
    for len in 0..=16 {
        if data.len() >= len {
            let chunk = &data[..len];
            let _ = decode_binary_literal(chunk);
        }
    }
});
