//! plan37 ①：PAX 数据集压缩转码工具——Zstd ↔ LZ4 对照实验用。
//!
//! 逐块读源 .pax（read_pax_block_v3_from_slice，压缩算法列内自描述）
//! → write_pax_block_with 以目标算法重编码 → 重建 .pax.idx（v1 旁车）。
//! 行数据零接触（keys/columns 原样搬运，仅列压缩层重编码）。
//!
//! BATCH1-🔴-6 后语义边界：源文件必须是 v3/v4（列帧 enc 6-9）——v2 源的
//! enc 4/5 COMP 列帧已随退役格式在读侧响亮报错；v2 备份
//! （benches/tpch_data.bak/50_lz4）的灾难恢复走 git revert 旧代码后运行
//! 本工具（plan46 §8.4：磁盘格式与代码版本一起回退）。
//! batch-1 计划：本工具骨架改造为 pax_v4_v5_transcode（v4→v5 迁移）。
//!
//! 用法：cargo run --release --features manual-bench --example pax_transcode -- <src.pax> <dst.pax> <lz4|zstd>
//! 例：  pax_transcode benches/tpch_data/50/lineitem.pax benches/tpch_data/50_lz4/lineitem.pax lz4

use std::io::{BufWriter, Read, Seek, Write};

use pks_db::storage::pax_backend::utils::pax_io_read::{
    read_pax_block_from_slice, read_pax_block_v3_from_slice,
};
use pks_db::storage::pax_backend::utils::pax_stream::read_pax_idx;
use pks_db::storage::pax_backend::utils::write_pax_block_with;
use pks_db::storage::pax_backend::CompressionAlgo;

// 与 pax_stream.rs 同源 idx 头（PAXI1 v1）
const PXI_MAGIC: &[u8; 4] = b"PXI1";
const PXI_VERSION: u32 = 1;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("用法: {} <src.pax> <dst.pax> <lz4|zstd>", args[0]);
        std::process::exit(2);
    }
    let src = std::path::PathBuf::from(&args[1]);
    let dst = std::path::PathBuf::from(&args[2]);
    let algo = match args[3].as_str() {
        "lz4" => CompressionAlgo::Lz4,
        "zstd" => CompressionAlgo::Zstd,
        other => {
            eprintln!("未知算法 {other}（支持 lz4|zstd）");
            std::process::exit(2);
        }
    };

    let idx_path = src.with_extension("pax.idx");
    let entries = read_pax_idx(&idx_path)
        .expect("读 idx 失败")
        .expect("src 缺 .pax.idx");
    let src_bytes = std::fs::metadata(&src).expect("src meta").len();
    println!(
        "源 {}（{:.1} MB，{} 块）→ {}（{:?}）",
        src.display(),
        src_bytes as f64 / 1e6,
        entries.len(),
        dst.display(),
        algo
    );

    let mut raw = Vec::new();
    std::fs::File::open(&src)
        .expect("open src")
        .read_to_end(&mut raw)
        .expect("read src");

    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).expect("create dst dir");
    }
    let mut w = BufWriter::new(std::fs::File::create(&dst).expect("create dst"));
    // header 直拷（magic/version/块数/列数/字段名表）——首块偏移即 header 终点。
    // plan37 ④b：写侧现在产出 v4 列帧 + v3 CRC 块帧，header version 必须升 4
    // （v4 帧若留在低版本文件里，老读侧会把 enc_tag=6/7 当非压缩流解析出垃圾）。
    let header_len = entries[0].0 as usize;
    let mut header = raw[..header_len].to_vec();
    header[4..8].copy_from_slice(&4u32.to_le_bytes());
    w.write_all(&header).expect("copy header");

    let mut idxw = BufWriter::new(std::fs::File::create(dst.with_extension("pax.idx")).expect("create idx"));
    idxw.write_all(PXI_MAGIC).unwrap();
    idxw.write_all(&PXI_VERSION.to_le_bytes()).unwrap();
    idxw.write_all(&(entries.len() as u32).to_le_bytes()).unwrap();

    // 列数与版本从 header 读：MAGIC(4)+VERSION(4)+num_blocks(4)+num_columns(4)
    // 版本 ≥3 = v3 帧（[CRC u32][payload]），v2 = 裸 payload——读侧分流
    // （实测既有数据集是 v2：idx offset 直接指向 row_count）。
    let num_columns =
        u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize;
    let version = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let is_v3 = version >= 3;

    let t0 = std::time::Instant::now();
    let mut cursor = header_len;
    let mut next_offset = header_len as u64; // 块边界 flush 后自查（与 pax_stream 同口径）
    for (i, (_src_off, row_count, key_min, key_max)) in entries.iter().enumerate() {
        let (block, consumed) = if is_v3 {
            read_pax_block_v3_from_slice(&raw[cursor..], num_columns, None)
                .unwrap_or_else(|e| panic!("块 {i} 解码失败: {e}"))
        } else {
            read_pax_block_from_slice(&raw[cursor..], num_columns, None)
                .unwrap_or_else(|e| panic!("块 {i} 解码失败: {e}"))
        };
        let block_offset = next_offset;
        write_pax_block_with(&mut w, &block, algo).expect("write block");
        w.flush().expect("块边界 flush（偏移记账）");
        next_offset = w.stream_position().expect("dst position");

        idxw.write_all(&block_offset.to_le_bytes()).unwrap();
        idxw.write_all(&row_count.to_le_bytes()).unwrap();
        idxw.write_all(&key_min.to_le_bytes()).unwrap();
        idxw.write_all(&key_max.to_le_bytes()).unwrap();

        // v3 读者的 consumed 已含 4B CRC 前缀（read_pax_block_v3_from_slice
        // 返回 consumed+4）；旧版此处再 +4 = 每块多跳 4B，块 1 起错位读出
        // 垃圾 enc_tag（2026-08-29 SF10 lineitem 首块 'string payload
        // truncated' 实证）。v1/v2 帧无 CRC，consumed 本来就是全量。
        cursor += consumed;
        if (i + 1) % 5000 == 0 {
            eprintln!("  {}/{} 块", i + 1, entries.len());
        }
    }
    w.write_all(&[0x00]).expect("聚类键 trailer（显式无键）");
    w.flush().expect("flush dst");
    idxw.flush().expect("flush idx");

    let dst_bytes = std::fs::metadata(&dst).expect("dst meta").len();
    println!(
        "完成：{} 块，{:.1} MB（{:.2}x）耗时 {:?}",
        entries.len(),
        dst_bytes as f64 / 1e6,
        dst_bytes as f64 / src_bytes as f64,
        t0.elapsed()
    );
}
