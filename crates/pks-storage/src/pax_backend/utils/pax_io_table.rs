//! PAX 持久化：表级加载

use super::pax_io::{PAX_MAGIC, PAX_VERSION, PaxFileHeader};
use memmap2::Mmap;
use pks_common::columnar_types::TypedColumn;
use pks_common::entity::{EntityDef, FieldType};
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
    // SAFETY: `file` 以只读方式打开，且 `mmap` 借用 `file`（`Mmap` 持有 `File` 句柄），
    // 在 `mmap` 存活期间 `file` 不会被 drop；本函数不会写或截断了该文件，故
    // 内存映射的底层文件内容保持稳定，无 UB。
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

    if version != 5 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            pks_common::i18n::msg(
                "load_table_from_file: PAX version {0} retired from production read path (120/120 migrated, plan46 §4.6); v4 backup restore via git revert",
                &[&version.to_string()],
            ),
        ));
    }
    load_blocks_v5(data, &mut pos, &mut table, num_columns)?;
    // v1.13 裁决：v5 盘上无聚类尾段——cluster_by 从 EntityDef 表级恢复
    table.cluster_by = entity.cluster_by.clone();
    // v5 头 seq 回填（写代际，后续 flush 从此 bump）
    let hdr = super::pax_io_v5::read_header_v5(data)?;
    table.seq = hdr.seq;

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
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "v5 block truncated",
            ));
        }
        let (block, consumed) = read_pax_block_v5_from_slice(&data[*pos..], num_columns, None)?;
        *pos += consumed;
        let mut block = block;
        // C-2 存储层 JSON 键 GIN：v5 格式不序列化 posting（随列数据确定性重建），
        // 盘载在此按块 keys 重建——崩溃恢复后索引即刻可用，无索引丢失风险。
        for (col_idx, flag) in table.gin_flags.iter().enumerate() {
            if *flag && let Some(col) = block.columns.get_mut(col_idx) {
                col.compute_gin(&block.keys);
            }
        }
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
