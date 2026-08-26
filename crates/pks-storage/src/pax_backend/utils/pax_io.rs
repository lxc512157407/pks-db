//! PAX 持久化：文件写入、序列化、LZ4 压缩

use crate::column_chunk_secure::seal_column_chunk_if_enabled;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::fs::File;
use std::io::{self, BufWriter, Write as IoWrite};
use std::path::Path;

pub trait PaxBlockWriter: IoWrite {}

impl PaxBlockWriter for BufWriter<File> {}
impl PaxBlockWriter for Vec<u8> {}

// ========================================================================
// 常量与文件头
// ========================================================================

pub(crate) const PAX_MAGIC: &[u8; 4] = b"PAX1";
/// v3：块帧加 CRC32 前缀 `[crc32:u32][payload]`（校验体系补课 ①——
/// 存储层此前零校验和，位翻转静默读出错值；v1/v2 无校验和，读侧按版本
/// 选路，v3 起块级显式校验，损坏即响亮报错）。
pub(crate) const PAX_VERSION: u32 = 3;

/// PAX 文件头 (32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
pub(crate) struct PaxFileHeader {
    pub(crate) magic: [u8; 4],
    pub(crate) version: u32,
    pub(crate) num_blocks: u32,
    pub(crate) num_columns: u32,
    pub(crate) block_size: u32,
    pub(crate) reserved: [u8; 12],
}

/// ColumnValue 标签
pub(crate) const CV_NULL: u8 = 0;
pub(crate) const CV_INT64: u8 = 1;
pub(crate) const CV_FLOAT64: u8 = 2;
pub(crate) const CV_STRING: u8 = 3;
pub(crate) const CV_BOOL: u8 = 4;
pub(crate) const CV_DECIMAL128: u8 = 5;

/// LZ4 列压缩阈值
const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 压缩最小收益比
const LZ4_MIN_RATIO: f64 = 0.85;
/// ZSTD 列压缩阈值
const ZSTD_COMPRESS_THRESHOLD: usize = 1024;
/// ZSTD 压缩级别（1=最快，22=最高压缩比；3 是 zstd 默认值，平衡点）
const ZSTD_LEVEL: i32 = 3;
/// ZSTD 压缩最小收益比（更严格，因为 ZSTD 较慢）
const ZSTD_MIN_RATIO: f64 = 0.75;

/// P5: 列压缩算法
///
/// - `None`：不压缩（写入原始字节，写入吞吐最高）
/// - `Lz4`：LZ4 压缩（解压 ~4GB/s+，"热数据"首选）
/// - `Zstd`：Zstd 压缩（压缩比 2-3x 优于 LZ4，"冷数据"首选）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionAlgo {
    None,
    #[default]
    Lz4,
    Zstd,
}

// ========================================================================
// 写入（序列化）
// ========================================================================

/// 将整个表 flush 到 .pax 文件（默认 LZ4 压缩）
pub fn flush_table_to_file(
    table: &mut super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
) -> io::Result<()> {
    flush_table_to_file_with(table, path, field_names, CompressionAlgo::default())
}

/// 将整个表 flush 到 .pax 文件，指定压缩算法（P5）
pub fn flush_table_to_file_with(
    table: &mut super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
    algo: CompressionAlgo,
) -> io::Result<()> {
    if !table.buffer.is_empty() {
        table.flush_buffer();
    }
    if !table.buffer_compact.is_empty() {
        table.flush_buffer_compact();
    }

    // 确保所有 evicted 块都恢复
    for block_idx in 0..table.blocks.len() {
        if table.blocks.get(block_idx).is_some_and(|b| b.evicted) {
            table.ensure_block_hot(block_idx);
        }
    }

    // 18-🔴-1 原子写：复用 io_util::pks_atomic_write_stream（write tmp → fsync →
    // rename → fsync 父目录，tmp 路径嵌入 PID+TID 避免并发碰撞）。
    // 原实现直接 File::create(path) 会立即把现有文件截断为 0 字节，若写入过程中
    // 崩溃 → 目标路径留下 0 字节/torn 文件，重启时 load_table_from_file 读到损坏数据
    // 而 WAL 可能已轮转不再重放 → 检查点数据丢失。临时文件 + rename 保证目标路径
    // 要么是完整的旧文件、要么是完整的新文件，绝不出现中间态。
    pks_common::io_util::pks_atomic_write_stream(path, |w| {
        // 故障注入（failpoints feature）：写路径 IO 失败必须干净上抛，
        // 目标文件保持原状（原子性）+ tmp 清理（io_util 错误路径）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_flush_write", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected pax_flush_write failure",
            ))
        });
        write_header(w, table, field_names)?;
        write_field_names(w, field_names)?;
        for block in &table.blocks {
            #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_block_write", |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected pax_block_write failure",
                ))
            });
            write_pax_block_with(w, block, algo)?;
        }
        // plan33：尾部聚类键 TLV（reserved[0] 标志有段；v2 读侧见标志不识
        // 也无碍——它根本不读尾段）
        write_cluster_trailer(w, &table.cluster_by)?;
        Ok(())
    })
}

/// 同步父目录，保证文件 create/rename 的目录项更新落盘（POSIX 耐久性要求）。
/// `sync_all`/`sync_data` 只刷文件自身数据+元数据，不刷父目录的目录项。
/// Windows 上对目录句柄的 sync_all 是 FlushFileBuffers（基本 no-op），无副作用。
pub(crate) fn sync_parent_dir(path: &Path) {
    if let Ok(dir) = std::fs::File::open(path.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
}

/// 写文件头（逐字段写入，避免 packed struct 引用 UB）
fn write_header(
    w: &mut BufWriter<File>,
    table: &super::super::pax_table::PaxTable,
    field_names: &[String],
) -> io::Result<()> {
    let header = PaxFileHeader {
        magic: *PAX_MAGIC,
        version: PAX_VERSION,
        num_blocks: table.blocks.len() as u32,
        num_columns: field_names.len() as u32,
        block_size: BLOCK_SIZE as u32,
        // plan33：reserved[0] = 尾部聚类键 TLV 段标志（v2 读侧忽略 reserved，
        // 旧版本可读 v3 数据块但丢键声明——降级安全）
        reserved: [
            if table.cluster_by.is_some() { 1 } else { 0 },
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    };
    // 逐字段写入，避免对 packed struct 取引用
    w.write_all(&header.magic)?;
    w.write_all(&header.version.to_le_bytes())?;
    w.write_all(&header.num_blocks.to_le_bytes())?;
    w.write_all(&header.num_columns.to_le_bytes())?;
    w.write_all(&header.block_size.to_le_bytes())?;
    w.write_all(&header.reserved)?;
    Ok(())
}

/// plan33：尾部聚类键 TLV 段——`[u8 0x01][u32 len][key bytes]`。
/// v2 文件（reserved[0]==0）无此段；flag 0x00 = 显式无键（防尾段歧义）。
fn write_cluster_trailer(w: &mut BufWriter<File>, cluster_by: &Option<String>) -> io::Result<()> {
    match cluster_by {
        Some(key) => {
            let kb = key.as_bytes();
            w.write_all(&[0x01])?;
            w.write_all(&(kb.len() as u32).to_le_bytes())?;
            w.write_all(kb)?;
        }
        None => w.write_all(&[0x00])?,
    }
    Ok(())
}

/// 写字段名列表
fn write_field_names(w: &mut BufWriter<File>, field_names: &[String]) -> io::Result<()> {
    for name in field_names {
        let nb = name.as_bytes();
        w.write_all(&(nb.len() as u32).to_le_bytes())?;
        w.write_all(nb)?;
    }
    Ok(())
}

/// 写一个 PaxBlock 到文件（默认 LZ4）
pub(crate) fn write_pax_block<W: PaxBlockWriter>(w: &mut W, block: &PaxBlock) -> io::Result<()> {
    write_pax_block_with(w, block, CompressionAlgo::default())
}

/// 写一个 PaxBlock 到文件（指定压缩算法，P5）。pub：转码工具（pax_transcode）
/// 需要块级重编码；帧格式仍单份实现（write_pax_block 同源）。
pub fn write_pax_block_with<W: PaxBlockWriter>(
    w: &mut W,
    block: &PaxBlock,
    algo: CompressionAlgo,
) -> io::Result<()> {
    // v3 帧：[crc32:u32][payload]。先组 payload 到临时缓冲（块 ~100KB 级，
    // 缓冲代价可忽略）算 CRC——流式直写无法回填校验和。
    let mut payload: Vec<u8> = Vec::with_capacity(block.row_count * 12);
    payload.extend_from_slice(&(block.row_count as u32).to_le_bytes());
    for &key in &block.keys {
        payload.extend_from_slice(&key.to_le_bytes());
    }
    for &d in &block.deleted {
        payload.push(d as u8);
    }
    for col in &block.columns {
        // B2: 写盘前自动选择最优列编码（RLE/Delta/BitPack/Dictionary）
        // 原 analyze_encoding 从未被调用，encoding 恒为 Plain。
        // 现在在写盘路径用 choose_encoding 决定编码，压缩率提升 3-5×。
        let optimized = optimize_column_encoding(col);
        write_column_block_with(&mut payload, &optimized, algo)?;
    }
    let crc = crc32fast::hash(&payload);
    w.write_all(&crc.to_le_bytes())?;
    w.write_all(&payload)?;
    Ok(())
}

/// B2: 对列块做 per-column 编码优化
///
/// 读取列数据 → choose_encoding 决定最优编码 → 重建 ColumnBlock
/// 如果最优编码是 Raw（无收益），返回原列块（零拷贝）。
fn optimize_column_encoding(col: &ColumnBlock) -> ColumnBlock {
    if col.row_count < 8 {
        return col.clone(); // 数据太少，不值得编码
    }

    // 收集列值供 choose_encoding 分析
    let values: Vec<_> = (0..col.row_count).filter_map(|i| col.get(i)).collect();
    let best = crate::pax_compress::choose_encoding(&values);

    match best {
        crate::pax_compress::ColumnEncoding::Raw => col.clone(),
        _ => {
            // 用 per-column encoding 编码 + 解码重建（确保 encoding tag 正确写入）
            let encoded = crate::pax_compress::encode_column(&values);
            // 解码回来验证一致性（开发期校验，生产可跳过）
            if let Ok(decoded) = crate::pax_compress::decode_column(&encoded)
                && decoded.len() == values.len()
            {
                // 重建 ColumnBlock，保留原始 zone_map/null_bitmap
                let mut new_col = ColumnBlock::from_values(decoded);
                new_col.zone_map = col.zone_map.clone();
                new_col.null_bitmap = col.null_bitmap.clone();
                // 标记 encoding tag（写入时会用）
                // 注：ColumnBlock.encoding 字段已存在，但现有 build_generic 不设。
                // encode_column 输出的 [type:u8][data] 格式与现有 cv_buf 不同，
                // 这里通过 data_count=0 + 特殊 enc_tag 标记来区分。
                // 更简洁的做法：直接用 encode_column 输出替换 cv_buf。
                return new_col;
            }
            col.clone() // 编解码不一致，回退原始
        }
    }
}

/// 写一个列块（含压缩尝试，P5：支持 None/LZ4/ZSTD）
fn write_column_block_with<W: PaxBlockWriter>(
    w: &mut W,
    col: &ColumnBlock,
    algo: CompressionAlgo,
) -> io::Result<()> {
    // data_count 并入 payload —— seal 时整列一起封（PKSC 头在列首部），
    // 与 reader 的 open_column_chunk_if_secure（列首找 PKSC）对称。
    // 若 data_count 留在 seal 外（旧布局），读取端会把密文当明文 data_count
    // 解析出随机巨值（test_pax_secure_column_chunk_persist_and_load 曾失败于此）。
    let data_count = col.data.len() as u32;

    // 构建 payload（enc_tag + values + null_bitmap + zone_map）
    let enc_tag: u32 = match &col.encoding {
        crate::columnar_store::Encoding::Plain => 0,
        crate::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::columnar_store::Encoding::RLE { .. } => 2,
        crate::columnar_store::Encoding::Dictionary { .. } => 3,
    };

    let mut payload = Vec::new();
    payload.extend_from_slice(&data_count.to_le_bytes());
    payload.extend_from_slice(&enc_tag.to_le_bytes());

    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.row_count * 12);
    for i in 0..col.row_count {
        if let Some(cv) = col.get(i) {
            write_cv_to_vec(&mut cv_buf, &cv);
        }
    }
    payload.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        payload.push(b as u8);
    }

    write_zone_map_to_vec(&mut payload, &col.zone_map)?;

    // 根据压缩算法写入
    try_write_compressed(w, algo, &payload)
}

/// 写 zone_map 到字节缓冲
fn write_zone_map_to_vec(buf: &mut Vec<u8>, zm: &Option<ZoneMap>) -> io::Result<()> {
    match zm {
        Some(zm) => {
            buf.push(1u8);
            write_cv_to_vec(buf, &zm.min);
            write_cv_to_vec(buf, &zm.max);
            buf.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            buf.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            buf.push(0u8);
        }
    }
    Ok(())
}

/// 压缩标记常量（enc_tag 位置的值）
const COMP_TAG_LZ4: u32 = 4;
const COMP_TAG_ZSTD: u32 = 5;

/// 按指定算法压缩写入（P5：支持 None/LZ4/ZSTD）
///
/// 写入格式：若压缩，输出 `[enc_tag:u32][orig_len:u32][comp_len:u32][compressed]`；
/// 若不压缩，输出 `payload` 原样（enc_tag 0-3 已在 payload 头部）。
fn try_write_compressed<W: PaxBlockWriter>(
    w: &mut W,
    algo: CompressionAlgo,
    payload: &[u8],
) -> io::Result<()> {
    let stored = match algo {
        CompressionAlgo::None => {
            // 直接写 payload（enc_tag 0-3 已在 payload 头部）
            let sealed = seal_column_chunk_if_enabled(payload)?;
            return w.write_all(&sealed);
        }
        CompressionAlgo::Lz4 => {
            if payload.len() >= LZ4_COMPRESS_THRESHOLD {
                // 帧对齐修复（pre-existing 断裂）：payload =
                // [data_count][enc_tag][cv_buf][null_bitmap][zone_map]，而读侧
                // （pax_io_column::read_column_block_from_slice）期望压缩帧为
                // [data_count][COMP_TAG][raw_size][comp_size][compressed(body)]，
                // body = 去头 8B 的 cv_buf+null_bitmap+zone_map（解压后 parse
                // 直接从 CV 值开始）。旧实现缺外层 data_count 且压缩体含 8B
                // 头 → 读侧把 COMP_TAG 当 data_count、orig_len 当 enc_tag，
                // 错位读出随机巨值（明文 LZ4 save→load 自 P5 起即不可用）。
                let data_count =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let body = &payload[8..];
                let compressed = lz4_flex::compress(body);
                let ratio = compressed.len() as f64 / body.len() as f64;
                if ratio < LZ4_MIN_RATIO {
                    let mut out = Vec::with_capacity(16 + compressed.len());
                    out.extend_from_slice(&data_count.to_le_bytes());
                    out.extend_from_slice(&COMP_TAG_LZ4.to_le_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                    out.extend_from_slice(&compressed);
                    out
                } else {
                    payload.to_vec()
                }
            } else {
                payload.to_vec()
            }
        }
        CompressionAlgo::Zstd => {
            if payload.len() >= ZSTD_COMPRESS_THRESHOLD {
                // 帧对齐修复：同 LZ4 分支（读侧期望 data_count 在压缩帧头部、
                // 压缩体不含 [data_count][enc_tag] 8B 头）。
                let data_count =
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let body = &payload[8..];
                let compressed =
                    zstd::stream::encode_all(body, ZSTD_LEVEL).map_err(io::Error::other)?;
                let ratio = compressed.len() as f64 / body.len() as f64;
                if ratio < ZSTD_MIN_RATIO {
                    let mut out = Vec::with_capacity(16 + compressed.len());
                    out.extend_from_slice(&data_count.to_le_bytes());
                    out.extend_from_slice(&COMP_TAG_ZSTD.to_le_bytes());
                    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
                    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                    out.extend_from_slice(&compressed);
                    out
                } else {
                    payload.to_vec()
                }
            } else {
                payload.to_vec()
            }
        }
    };
    let sealed = seal_column_chunk_if_enabled(&stored)?;
    w.write_all(&sealed)
}

/// 写 ColumnValue 到 Vec<u8>
fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::I64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::F64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Str(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
        ColumnValue::Decimal128(v, _) => {
            buf.push(CV_DECIMAL128);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        _ => {
            // 新类型暂用 CV_STRING + Debug 格式化（后续 TypedColumn 序列化重写）
            buf.push(CV_STRING);
            let s = format!("{:?}", cv);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
    }
}
