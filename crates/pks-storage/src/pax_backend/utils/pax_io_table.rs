//! PAX 持久化：表级加载

use super::pax_io::{PAX_MAGIC, PAX_VERSION, PaxFileHeader};
use super::pax_io_read::{read_pax_block_parallel, read_pax_block_v3_parallel};
use pks_common::columnar_types::TypedColumn;
use pks_common::entity::{EntityDef, FieldType};
use memmap2::Mmap;
use std::fs::File;
use std::io;
use std::mem;
use std::path::Path;

/// 从 .pax 文件加载表（生产路径：pax_backend/mod.rs::open_path 调用）
pub fn load_table_from_file(
    path: &Path,
    entity: &EntityDef,
) -> io::Result<super::super::pax_table::PaxTable> {
    let file = File::open(path)?;
    let mmap = unsafe { Mmap::map(&file)? };
    let data = &mmap[..];
    let mut pos = 0;

    // v1.12 头预读规则：version 分流前只能保证 32B（v4 32B / v5 40B）
    let (version, hdr_size) = super::pax_io_v5::read_header_any(data)?;
    pos += hdr_size;

    // 跳过 flush_table_to_file 写入的字段名列表 ([len:u32][bytes] × N)
    for _ in 0..entity.fields.len() {
        if pos + 4 > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "PAX field name length truncated",
            ));
        }
        let name_len =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if pos + name_len > data.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "PAX field name truncated",
            ));
        }
        pos += name_len;
    }

    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();

    let mut table = super::super::pax_table::PaxTable::new(entity);
    let num_columns = field_names.len();

    if version == 5 {
        load_blocks_v5(data, &mut pos, &mut table, num_columns)?;
        // v1.13 裁决：v5 盘上无聚类尾段——cluster_by 从 EntityDef 表级恢复
        table.cluster_by = entity.cluster_by.clone();
        // v5 头 seq 回填（写代际，后续 flush 从此 bump）
        let hdr = super::pax_io_v5::read_header_v5(data)?;
        table.seq = hdr.seq;
    } else {
        load_blocks(data, &mut pos, &mut table, num_columns)?;
    }

    // P2x：Decimal128 scale 回填。pax_io 读侧构造 TypedColumn::Decimal128 时
    // scale 占位 0（schema 才是 scale 权威，见 pax_io_column v4 定宽与 v1-v3
    // 逐值路径），但行读路径 column_get_compact 直接消费存储的 scale——不回
    // 填则重启后 decimal 行读值错 10^scale 倍、等值/范围过滤与聚合量级全错，
    // 且 update_row 重算的 zone map 产出假边界（范围查询剪掉本该命中的块 =
    // 静默丢行）。scan_columns chunk 路径在读取时从 field_types 取 scale
    // （pax_table_scan），行路径无 schema 上下文，必须在加载后统一回填——
    // scale 是 TypedColumn::Decimal128 的值字段（u8），原地改写零拷贝。
    for (col_idx, field) in entity.fields.iter().enumerate() {
        let FieldType::Decimal { scale, .. } = &field.field_type else {
            continue;
        };
        for block in &mut table.blocks {
            if let Some(col) = block.columns.get_mut(col_idx)
                && let TypedColumn::Decimal128(_, stored) = &mut col.data
            {
                *stored = *scale;
            }
        }
    }

    // v4 路径：plan33 尾部聚类键 TLV 段（reserved[0]==1 才有；v5 不写尾段，
    // cluster_by 从 entity 恢复——v1.13 裁决）。尾段短/截断容忍降级 None。
    if version < 5 {
        let header = read_header(data)?;
        if header.reserved[0] == 1 && pos < data.len() {
            table.cluster_by = read_cluster_trailer(&data[pos..]);
        }
    }

    Ok(table)
}

/// v5 块序列加载（read_header_any 分流后）
fn load_blocks_v5(
    data: &[u8],
    pos: &mut usize,
    table: &mut super::super::pax_table::PaxTable,
    num_columns: usize,
) -> io::Result<()> {
    use super::pax_io_v5::read_pax_block_v5_from_slice;
    let header = super::pax_io_v5::read_header_v5(data)?;
    for _ in 0..header.num_blocks {
        if *pos + 8 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "v5 block truncated"));
        }
        let (block, consumed) = read_pax_block_v5_from_slice(&data[*pos..], num_columns, None)?;
        *pos += consumed;
        let block_idx = table.blocks.len();
        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }
        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            table.aeris.add_block(min_key, max_key);
        }
        table.total_rows += block.row_count;
        table.blocks.push(block);
    }
    Ok(())
}

/// 读尾部聚类键 TLV：`[u8 flag][u32 len][bytes]`。
/// flag 0x00 = 无键；0x01 = 键在后续字节；其它/截断/非 UTF-8 → None（降级）。
fn read_cluster_trailer(tail: &[u8]) -> Option<String> {
    let flag = *tail.first()?;
    match flag {
        0x00 => None,
        0x01 => {
            if tail.len() < 5 {
                return None;
            }
            let len = u32::from_le_bytes([tail[1], tail[2], tail[3], tail[4]]) as usize;
            let kb = tail.get(5..5 + len)?;
            std::str::from_utf8(kb).ok().map(|s| s.to_string())
        }
        _ => None,
    }
}

/// 从字节切片安全读取 PaxFileHeader（避免 packed struct UB）
fn read_header(data: &[u8]) -> io::Result<PaxFileHeader> {
    let hdr_size = mem::size_of::<PaxFileHeader>();
    if data.len() < hdr_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PAX file too small",
        ));
    }
    // 逐字段解析，避免对 packed struct 取引用（UB）
    let magic: [u8; 4] = data[0..4]
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "magic parse failed"))?;
    let version = u32::from_le_bytes(
        data[4..8]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "version parse failed"))?,
    );
    let num_blocks = u32::from_le_bytes(
        data[8..12]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "num_blocks parse failed"))?,
    );
    let num_columns = u32::from_le_bytes(
        data[12..16]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "num_columns parse failed"))?,
    );
    let block_size = u32::from_le_bytes(
        data[16..20]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "block_size parse failed"))?,
    );
    let reserved: [u8; 12] = data[20..32]
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "reserved parse failed"))?;
    Ok(PaxFileHeader {
        magic,
        version,
        num_blocks,
        num_columns,
        block_size,
        reserved,
    })
}

/// 校验 PAX 文件头
fn validate_header(data: &[u8], pos: &mut usize) -> io::Result<()> {
    let hdr_size = mem::size_of::<PaxFileHeader>();
    if data.len() < hdr_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PAX file too small",
        ));
    }
    let header = read_header(data)?;
    *pos += hdr_size;

    if &header.magic != PAX_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid PAX magic",
        ));
    }
    // v1/v2 旧文件仍可读（块帧无 CRC，读侧按版本选路）；仅拒绝未知高版本。
    if header.version == 0 || header.version > PAX_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported PAX version",
        ));
    }
    Ok(())
}

/// 加载所有数据块
fn load_blocks(
    data: &[u8],
    pos: &mut usize,
    table: &mut super::super::pax_table::PaxTable,
    num_columns: usize,
) -> io::Result<()> {
    // 重新读取 header 获取 num_blocks（已在 validate 中消费）
    let header = read_header(data)?;

    let has_block_crc = header.version >= 3;
    for _ in 0..header.num_blocks {
        let (block, new_pos) = if has_block_crc {
            read_pax_block_v3_parallel(&data[*pos..], num_columns, None)?
        } else {
            read_pax_block_parallel(&data[*pos..], num_columns, None)?
        };
        *pos += new_pos;
        let block_idx = table.blocks.len();

        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            table.aeris.add_block(min_key, max_key);
        }

        table.total_rows += block.row_count;
        table.blocks.push(block);
    }
    Ok(())
}
