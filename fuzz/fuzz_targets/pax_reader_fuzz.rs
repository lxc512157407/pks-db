//! Fuzz target: PAX v5 参考读取器（pks-format）对畸形/截断输入的鲁棒性
//!
//! pks-format 是 PAX v5 的"冻结格式可执行规格"参考读取器（只解码、不编码），
//! 计算节点只依赖本 crate 即可读 PAX 文件。作为解析器，它的首要安全属性是：
//! **任意字节喂入解码路径，必须永不 panic / OOB 读 / 死循环**——要么返回 Ok，
//! 要么返回 Err（PaxError）。这是 parser fuzzing 的 canonical 场景。
//!
//! 不变式：
//! 1. malformed 输入不得 panic（任意解码入口必须返回 Result，不得 unwrap 越界）
//! 2. 成功解析时"已消费字节数"不得超出输入长度（防过读/OOB）
//!
//! 运行（需 libFuzzer + nightly，CI 用 Linux 跑）：
//!   cargo +nightly fuzz run pax_reader_fuzz -- -runs=50000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_format::pax::{Block, ColumnFrame, PaxFile};
use pks_format::{BitReader, Cursor, read_varint_u32};

/// 从前 8 字节派生一个 file_offset（越界也只影响内部计算，须不 panic）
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

fuzz_target!(|data: &[u8]| {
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
});
