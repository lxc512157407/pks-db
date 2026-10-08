//! 表落盘与压缩策略（自 pax_io/mod.rs 1:1 下沉）：CompressionAlgo + flush_table 家族。

//! PAX 持久化：文件写入、序列化、LZ4 压缩

use super::consts::{CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING};
use crate::column_chunk_secure::seal_column_chunk_if_enabled;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::fs::File;
use std::io::{self, BufWriter, Write as IoWrite};
use std::path::Path;

/// 尝试把列块编码成 v4 帧（定宽/变长）。None = 不在覆盖集（罕见变体回退
/// 老 tag 流路径）。
// P5: 列压缩算法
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
    table: &mut super::super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
) -> io::Result<()> {
    flush_table_to_file_with(table, path, field_names, CompressionAlgo::default())
}

/// 将整个表 flush 到 .pax 文件，指定压缩算法（P5）
pub fn flush_table_to_file_with(
    table: &mut super::super::super::pax_table::PaxTable,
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

    // plan ④（2026-10-07）更新写放大摊薄：原地更新热路径只做 O(1) 外扩
    // （`widen_zone_map`），min/max 是放宽后的保守值。此处（checkpoint/merge
    // 全量落盘）只对**脏块**精确重算 zone_map，把"每更新一次的整列扫描"收敛到
    // 低频检查点，且保持剪枝精度不退化。仅脏块参与，全表重写成本不变量级。
    for bi in table.block_dirty.dirty_blocks() {
        if let Some(block) = table.blocks.get_mut(bi) {
            for col in block.columns.iter_mut() {
                col.compute_zone_map();
            }
        }
    }

    // 18-🔴-1 原子写：复用 io_util::pks_atomic_write_stream（write tmp → fsync →
    // rename → fsync 父目录，tmp 路径嵌入 PID+TID 避免并发碰撞）。
    // 原实现直接 File::create(path) 会立即把现有文件截断为 0 字节，若写入过程中
    // 崩溃 → 目标路径留下 0 字节/torn 文件，重启时 load_table_from_file 读到损坏数据
    // 而 WAL 可能已轮转不再重放 → 检查点数据丢失。临时文件 + rename 保证目标路径
    // 要么是完整的旧文件、要么是完整的新文件，绝不出现中间态。
    // batch-1：写侧切 v5（plan46 §4.6 兼容政策——写入永远 version=5；v4 读臂
    // 仅过渡期保留至全量迁移完成）。seq 每次 flush bump = 新写代际（与 idx v3 配对）。
    let new_seq = table.seq + 1;
    let mut flushed_seq = table.seq;
    let result = pks_common::io_util::pks_atomic_write_stream(path, |w| {
        // 故障注入（failpoints feature）：写路径 IO 失败必须干净上抛，
        // 目标文件保持原状（原子性）+ tmp 清理（io_util 错误路径）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_flush_write", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected pax_flush_write failure",
            ))
        });
        super::super::pax_io_v5::write_header_v5(
            w,
            table.blocks.len() as u32,
            field_names.len() as u32,
            BLOCK_SIZE as u32,
            super::super::pax_io_v5::BLOCK_BYTES_DEFAULT,
            new_seq,
        )?;
        write_field_names(w, field_names)?;
        for block in &table.blocks {
            #[cfg(feature = "failpoints")]
            fail::fail_point!("pax_block_write", |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected pax_block_write failure",
                ))
            });
            super::super::pax_io_v5::write_pax_block_v5(w, block)?;
        }
        // v1.13 裁决：聚类 TLV 尾段随 v5 终结——cluster_by 迁 EntityDef 表级
        // 承载，盘上文件不再写尾段（v4 读臂的尾段解析保留至迁移完成）。
        flushed_seq = new_seq;
        Ok(())
    });
    if result.is_ok() {
        table.seq = flushed_seq;
        // plan53 §2.3 地基（2026-10-09）：flush 成功 → manifest 登记本代际的
        // 文件身份（seq 单调链，AS OF 查找的持久凭据）。见 snapshot_manifest
        // 模块头——登记失败不阻塞 flush（增强面非正确性面），仅 warn。
        register_snapshot_manifest(table, path, flushed_seq);
    }
    result
}

/// flush 成功后的 manifest 登记：文件内容摘要（整文件字节哈希 + 长度）
/// + seq 追加进 sidecar 并原子持久化。失败仅 warn——`.pax` 本体 + v5 头
/// seq 才是正确性凭据，manifest 断链不破坏任何现有读写路径。
fn register_snapshot_manifest(
    table: &super::super::super::pax_table::PaxTable,
    path: &Path,
    seq: u64,
) {
    use super::super::snapshot_manifest::TableSnapshotManifest;
    let Some(dir) = path.parent() else { return };
    let file_bytes = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(_) => return,
    };
    // 内容摘要：整文件字节哈希（flush 刚写完，页缓存热；量级 = 表大小，
    // checkpoint 频率下可忍。后续若成瓶颈再换"头 seq+长度"轻量身份——
    // 摘要算法是 manifest 内部实现，不影响登记链语义）。
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match std::fs::read(path) {
        Ok(bytes) => {
            use std::hash::Hasher;
            hasher.write(&bytes);
            let content_hash = hasher.finish();
            let mut manifest = match TableSnapshotManifest::load(dir, &table.table_name) {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!(table = %table.table_name, error = %e, "snapshot manifest load failed; skip registration");
                    return;
                }
            };
            manifest.register(seq, content_hash, file_bytes);
            if let Err(e) = manifest.persist(dir) {
                tracing::warn!(table = %table.table_name, error = %e, "snapshot manifest persist failed (non-fatal)");
            }
        }
        Err(e) => {
            tracing::warn!(table = %table.table_name, error = %e, "snapshot manifest read-back failed; skip registration");
        }
    }
}

/// 同步父目录，保证文件 create/rename 的目录项更新落盘（POSIX 耐久性要求）。
/// `sync_all`/`sync_data` 只刷文件自身数据+元数据，不刷父目录的目录项。
/// Windows 上对目录句柄的 sync_all 是 FlushFileBuffers（基本 no-op），无副作用。
pub(crate) fn sync_parent_dir(path: &Path) {
    if let Ok(dir) = std::fs::File::open(path.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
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

// BATCH1-🔴-3 修复:原问题——COMP_TAG_LZ4/ZSTD 常量与 try_write_compressed
// （写侧 legacy 压缩帧路径）随 Phase A-2 覆盖集扩容失去全部生产调用方
// （v4 帧内 region 级自带压缩，write_region zstd L3）——已删除。读侧
// enc 4/5 解压臂保留（v2/v3 存量文件与迁移工具依赖，pax_io_read.rs 链路）。

/// 写 ColumnValue 到 Vec<u8>（pub(crate)：idx v2 统计节复用同一 cv 编码）
pub(crate) fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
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

// ═══ R1（plan41-coverage-closure）：flush/load 三压缩算法往返 + 覆盖写语义 ═══
