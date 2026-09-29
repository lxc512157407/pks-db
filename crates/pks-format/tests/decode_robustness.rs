//! PAX v5 参考读取器解码鲁棒性回归测试（plan41 测试体系补齐）。
//!
//! pks-format 是"冻结格式可执行规格"参考读取器（只解码、不编码），首要安全属性：
//! **任意字节喂入解码路径必须永不 panic / OOB 读 / 死循环**——要么 Ok 要么 Err。
//! 本测试跑在常规 `cargo test`（PR 门禁）；同义深度 fuzz 见
//! `fuzz/fuzz_targets/pax_reader_fuzz.rs`（cargo +nightly fuzz）。
//!
//! 不变式：
//! 1. 任意输入解码不得 panic（返回 Result，不得 unwrap 越界）
//! 2. 成功解析时"消费字节数"不得超出输入长度（防过读/OOB）

use pks_format::pax::*;
use pks_format::{BitReader, Cursor, read_varint_u32};

/// 从前 8 字节派生 file_offset（越界也只影响内部计算，须不 panic）
fn derive_offset(data: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    if data.len() >= 8 {
        b.copy_from_slice(&data[..8]);
    } else {
        for (i, x) in data.iter().enumerate() {
            b[i] = *x;
        }
    }
    u64::from_le_bytes(b)
}

#[test]
fn decode_never_panics_on_garbage() {
    // 固定边界样例 + 确定性伪随机字节序列（不引入 rand 依赖）
    let mut patterns: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 1],
        vec![0u8; 16],
        vec![0xFFu8; 64],
        vec![0xAAu8; 33],
        (0u8..=255).collect(),
    ];

    let mut seed: u64 = 0x1234_5678_9abc_def0;
    for _ in 0..256 {
        let len = (seed as usize) % 257; // 0..=256
        let mut v = Vec::with_capacity(len);
        for _ in 0..len {
            // 确定性 LCG（不引入 rand 依赖），步进并产出 1 字节
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            v.push((seed >> 33) as u8);
        }
        patterns.push(v);
    }

    for data in &patterns {
        // 1) 文件头解析（PaxFile 借用 data，作用域内即丢）
        let _ = PaxFile::parse_pax(data);

        // 2) 块解析（核心入口）
        let off = derive_offset(data);
        if let Ok((mut blk, consumed)) = Block::parse(data, off) {
            assert!(
                consumed <= data.len(),
                "Block::parse 过读：consumed={consumed} > len={}",
                data.len()
            );
            // 列解析：用数据派生列数（越界不得 panic，应返回 Err）
            let ncols = (data.first().copied().unwrap_or(0) as usize) % 32 + 1;
            let _ = blk.parse_columns(ncols);
        }

        // 3) 列帧解析（expected_rows 派生自首字节）
        let erows = u32::from_le_bytes([data.first().copied().unwrap_or(0), 0, 0, 0]);
        if let Ok((_, consumed)) = ColumnFrame::parse(data, erows) {
            assert!(
                consumed <= data.len(),
                "Frame::parse 过读：consumed={consumed} > len={}",
                data.len()
            );
        }

        // 4) 变长整数 + 位读取原语（无 panic）
        let mut cur = Cursor::new(data);
        let _ = read_varint_u32(&mut cur);
        let mut br = BitReader::new(data);
        let nbits = (data.first().copied().unwrap_or(0) % 64) as u8;
        let _ = br.read_bits(nbits.max(1));
    }
}
