//! PaxStreamTableWriter 流式写（自 pax_stream.rs 1:1 下沉）：create/push_row/write_block/finish。

//! plan36 S1a：.pax 流式物化 writer——一次生成终身复用的落盘侧。
//!
//! 与 `flush_table_to_file_with`（全表驻留后一次性落盘）相对，本模块把
//! "攒块→编码压缩→append 文件→即弃"流水化：内存界 = 单块（BLOCK_SIZE 行），
//! 与表规模无关。TPC-H SF=3 lineitem 1.8 亿行物化期内存 MB 级。
//!
//! 值保真度由结构保证：行值进 `PaxTable.buffer`（与 `insert_row`/DSQP 写入
//! 同一 JSON→列存转换路径 `flush_buffer → build_block_from_values`），块由
//! `write_pax_block_with` 写出（与 `save()` 同一编码+压缩出口）——不手工
//! 复刻任何转换逻辑。chunk 表无 persistence，`maybe_rebalance` 首行即返回，
//! 无 evict 空壳风险。
//!
//! 布局与 flush_table_to_file_with 逐字节对齐（header + 字段名表 + 块序列 +
//! 尾部 0x00），产物可被 `load_table_from_file` / `open_path` 直接读取。
//!
//! 旁车索引 `<table>.pax.idx`：
//! - v1：逐块 `[offset u64][row_count u32][key_min i64][key_max i64]`，28B/块
//! - v2（plan44 W1）：基表（同 v1）+ 尾部追加统计节 `PXS1` magic，每块每列
//!   `[null u64][distinct u64]`——供 LazyPaxSource 免解压聚合 null_count，
//!   规划期消除 Q2/Q19 的 15~25ms 统计税。min/max 按列存储但当前不聚合
//!   （plan43 E2 落地时再用）。大 SF 自动落精简档（仅 null/distinct，
//!   块数超阈值切换）。

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::Path;

use serde_json::Value;

use crate::columnar_store::BLOCK_SIZE;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::entity::EntityDef;

use super::super::pax_io::{CompressionAlgo, PAX_MAGIC};
use super::super::pax_io_v5::{write_header_v5, write_pax_block_v5};
use super::finish::cluster_buffer_cap;
use super::{PAX_HEADER_SIZE, PXI_MAGIC, PXI_VERSION, PXS_MAGIC};

/// 流式 .pax 表 writer。
///
/// 用法：`create()` 开文件写头 → 逐行 `push_row()`（json! 行值，攒满
/// BLOCK_SIZE 即落盘一个块并清空 chunk 表）→ `finish()` 收尾（刷残余块 +
/// 尾 0x00 + fsync）。`total_rows` 必须精确——header 的 num_blocks 由它
/// 预计算（确定性生成器的行数先验已知），写完校验块数一致否则报错。
pub struct PaxStreamTableWriter {
    pub(crate) w: BufWriter<File>,
    pub(crate) idx: Option<BufWriter<File>>,
    pub(crate) entity: EntityDef,
    pub(crate) chunk: PaxTable,
    pub(crate) algo: CompressionAlgo,
    pub(crate) blocks_written: u32,
    pub(crate) expected_blocks: u32,
    /// 下一块在 .pax 中的起始偏移（idx 记账依赖块边界 flush 的真实文件位）
    pub(crate) next_offset: u64,
    /// .pax 本体路径（finish 时目录项 sync 用）
    pub(crate) path: std::path::PathBuf,
    /// idx v3 列统计节临时文件组（每列一个——列优先布局 [每列 num_blocks 条]，
    /// 流式按块写需按列分流；finish 时逐列 append 回 idx）。内存界=单块×列。
    pub(crate) stats_tmp: Vec<BufWriter<File>>,
    pub(crate) num_columns: usize,
    /// 统计节临时文件路径组（finish 时清理）
    pub(crate) stats_tmp_paths: Vec<std::path::PathBuf>,
    /// idx v3 bloom 条目流（按块序 [bitmap_len u32][bitmap]；索引列=主键）
    pub(crate) bloom_tmp: Option<BufWriter<File>>,
    /// bloom 临时文件路径
    pub(crate) bloom_tmp_path: std::path::PathBuf,
    /// 二十九期：聚类键（entity.cluster_by）。Some = push_row 行进缓冲、
    /// finish 时按该列排序后统一落块（bulk 聚类物化——zone map 收紧，
    /// 日期窗剪枝 8×）。None = 原流式直写。内存界 = 全表行（bulk 物化
    /// 场景；运行时增量聚类需 run-based 存储，登记未来）。
    pub(crate) cluster_by: Option<String>,
    /// 二十九期：聚类模式的行缓冲（push_row 暂存，finish 排序落块）
    pub(crate) cluster_rows: Vec<(i64, Vec<Value>)>,
}

impl PaxStreamTableWriter {
    /// 打开 `<path>`（.pax 本体）与 `<path>.idx`（旁车索引）开始流式写入。
    /// `total_rows` 用于预写 header.num_blocks；`write_idx` 为 false 时不产
    /// idx（小表无所谓随机访问时可省）。
    pub fn create(
        path: &Path,
        entity: &EntityDef,
        total_rows: u64,
        algo: CompressionAlgo,
        write_idx: bool,
    ) -> io::Result<Self> {
        let expected_blocks = total_rows.div_ceil(BLOCK_SIZE as u64) as u32;
        let num_columns = entity.fields.len() as u32;

        let mut w = BufWriter::new(File::create(path)?);
        // batch-1：流式物化切 v5（写入恒 version=5，§4.6）；头 40B 含 seq
        //（物化文件首代际 = 1，与 idx v3 的 seq 配对）
        write_header_v5(
            &mut w,
            expected_blocks,
            num_columns,
            BLOCK_SIZE as u32,
            super::super::pax_io_v5::BLOCK_BYTES_DEFAULT,
            1,
        )?;
        // 字段名表：[len u32][bytes] × N（与 write_field_names 一致）
        for f in &entity.fields {
            let nb = f.name.as_bytes();
            w.write_all(&(nb.len() as u32).to_le_bytes())?;
            w.write_all(nb)?;
        }
        w.flush()?;
        // 目录项耐久：新建文件的目录项不 sync 父目录，掉电后 create 可能
        // 丢失（文件 fsync 不覆盖目录项）——物化数据集是长存资产，必须钉住。
        super::super::pax_io::sync_parent_dir(path);

        let idx = if write_idx {
            let mut idx = BufWriter::new(File::create(path.with_extension("pax.idx"))?);
            // idx v3（plan46 §4.4 v1.13）：头 28B + bloom 参数 11B。
            // [PXI1][version=3][seq u64][stats_mode=3][reserved 3B][num_blocks][header_crc32]
            idx.write_all(PXI_MAGIC)?;
            idx.write_all(&3u32.to_le_bytes())?;
            idx.write_all(&1u64.to_le_bytes())?; // seq（与 .pax v5 头配对）
            idx.write_all(&[3u8])?; // stats_mode=3（bloom+列统计）
            idx.write_all(&[0u8; 3])?; // reserved
            idx.write_all(&expected_blocks.to_le_bytes())?;
            let crc_pos = idx.stream_position()?;
            let crc = crc32fast::hash(&{
                let mut head = Vec::new();
                head.extend_from_slice(PXI_MAGIC);
                head.extend_from_slice(&3u32.to_le_bytes());
                head.extend_from_slice(&1u64.to_le_bytes());
                head.extend_from_slice(&[3u8]);
                head.extend_from_slice(&[0u8; 3]);
                head.extend_from_slice(&expected_blocks.to_le_bytes());
                head
            });
            idx.write_all(&crc.to_le_bytes())?;
            let _ = crc_pos;
            // bloom 参数 11B：bits_per_key=10（误判率 ≈1% 口径）/seed=0/algo=0
            //（SipHash-1-3 双哈希；bloom 位图实生成待 bloom 构建器，条目暂恒
            // absent——布局就绪、数据后补，v3 读侧语义不变）
            idx.write_all(&10u16.to_le_bytes())?;
            idx.write_all(&0u64.to_le_bytes())?;
            idx.write_all(&[0u8])?;
            idx.flush()?;
            // 旁车 idx 同钉目录项
            super::super::pax_io::sync_parent_dir(&path.with_extension("pax.idx"));
            Some(idx)
        } else {
            None
        };

        // idx v3 列统计节临时文件组：每列一个（列优先布局，流式按块写分流）
        let mut stats_tmp = Vec::new();
        let mut stats_tmp_paths = Vec::new();
        let mut bloom_tmp: Option<BufWriter<File>> = None;
        if write_idx {
            for ci in 0..num_columns {
                let sp = path.with_extension(format!("pax.idx.stat{ci}.tmp"));
                stats_tmp.push(BufWriter::new(File::create(&sp)?));
                stats_tmp_paths.push(sp);
            }
            bloom_tmp = Some(BufWriter::new(File::create(
                path.with_extension("pax.idx.bloom.tmp"),
            )?));
        }

        let names_bytes: usize = entity.fields.iter().map(|f| 4 + f.name.len()).sum();
        Ok(Self {
            w,
            idx,
            entity: entity.clone(),
            chunk: PaxTable::new(entity),
            algo,
            blocks_written: 0,
            expected_blocks,
            // v5 头 40B（plan46 §4.1；v4 是 32B——PAX_HEADER_SIZE 常量已不适用）
            next_offset: (40 + names_bytes) as u64,
            path: path.to_path_buf(),
            stats_tmp,
            num_columns: num_columns as usize,
            stats_tmp_paths,
            bloom_tmp,
            bloom_tmp_path: path.with_extension("pax.idx.bloom.tmp"),
            cluster_by: entity.cluster_by.clone(),
            cluster_rows: Vec::new(),
        })
    }

    /// 追加一行（键 + json! 对象行值——与 DSQP Insert 的行形态一致）。
    /// 缺失字段补 Null（与 insert_row 语义相同）。攒满一个块即编码压缩
    /// 落盘并清空 chunk 表（内存界 = 单块）。
    pub fn push_row(&mut self, key: i64, row: Value) -> io::Result<()> {
        let Some(map) = row.as_object() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                pks_common::i18n::msg("pax_stream::push_row: row value must be a JSON object", &[]),
            ));
        };
        let vec: Vec<Value> = self
            .entity
            .fields
            .iter()
            .map(|f| map.get(&f.name).cloned().unwrap_or(Value::Null))
            .collect();
        // 二十九期：聚类模式下行进缓冲（不攒块直写），finish 时按
        // cluster_by 排序后统一走 build_block_from_values 落块。
        // BATCH-49 评审防御：聚类内存界 = 全表行（JSON 行 ×N），无上限时
        // 大 SF bulk 物化直接 OOM 全机——行数超限报 InvalidData（物化失败
        // 优于 OOM）。默认 10_000_000（SF=10 的 6M 行已验证路径不受影响），
        // PKS_CLUSTER_BUFFER_MAX_ROWS 可调；更大规模需外部排序（BATCH-15
        // 三十期登记未来）。env 经 OnceLock 缓存，不占逐行热路径。
        if self.cluster_by.is_some() {
            if self.cluster_rows.len() >= cluster_buffer_cap() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    pks_common::i18n::msg(
                        "pax_stream: cluster buffer {0} rows reached cap {1} (cluster memory bound = whole table; PKS_CLUSTER_BUFFER_MAX_ROWS tunable; larger scales need external sort — BATCH-15/BATCH-49)",
                        &[
                            &self.cluster_rows.len().to_string(),
                            &cluster_buffer_cap().to_string(),
                        ],
                    ),
                ));
            }
            self.cluster_rows.push((key, vec));
            return Ok(());
        }
        self.chunk.buffer.push((key, vec));
        if self.chunk.buffer.len() >= BLOCK_SIZE {
            // 直接走 PaxTable 的同一构块函数（值保真度不变），但**不过
            // register_block**：流式 writer 的 chunk 表是即弃表，key_index
            // （60M 键全量累积）/ aeris（add_block 每块全量重训分段模型，
            // 58594 块累计 O(n³)——SF=100 lineitem 7 小时的元凶）/ tiered
            // 注册对落盘即弃的块全是无用功（2026-08-28 归因修复）。
            let block = PaxTable::build_block_from_values(
                &self.chunk.buffer,
                &self.chunk.field_names,
                &self.chunk.field_types,
            );
            self.chunk.buffer.clear();
            self.write_block(block)?;
        }
        Ok(())
    }

    pub fn write_block(
        &mut self,
        block: crate::pax_backend::pax_blocks::PaxBlock,
    ) -> io::Result<()> {
        let offset = self.next_offset;
        let key_min = block.keys.iter().copied().min().unwrap_or(0);
        let key_max = block.keys.iter().copied().max().unwrap_or(0);

        // idx v3 列统计节（v1.13）：每列临时文件流式写本块 (null u32, distinct u32)。
        // zone_map None（全 null/无全序列列）→ null_count=块行数（真值）、distinct=0。
        // write_idx=false 时 stats_tmp 为空组——跳过（idx 未启用）
        if self.stats_tmp.len() == self.num_columns {
            for (ci, col) in block.columns.iter().enumerate() {
                let (nc, dc) = match &col.zone_map {
                    Some(zm) => (zm.null_count as u32, zm.distinct_count as u32),
                    None => (block.row_count as u32, 0),
                };
                self.stats_tmp[ci].write_all(&nc.to_le_bytes())?;
                self.stats_tmp[ci].write_all(&dc.to_le_bytes())?;
            }
        }

        // v5 块帧（block_len 自描述 + deleted 位图 + v5 列帧）
        write_pax_block_v5(&mut self.w, &block)?;
        self.w.flush()?; // 块边界 flush：stream_position 反映真实文件偏移（idx 记账依赖）
        let end = self.w.stream_position()?;

        // idx v3 bloom 条目：索引列（主键 col0）非 null 值 → 位图
        //（附录 D.2 输入口径：I64 定宽 LE 原样；10bit/key、k=7、seed=0）
        if let Some(bt) = self.bloom_tmp.as_mut() {
            let key_items: Vec<Vec<u8>> = block
                .keys
                .iter()
                .map(|k| k.to_le_bytes().to_vec())
                .collect();
            let refs: Vec<&[u8]> = key_items.iter().map(|v| v.as_slice()).collect();
            let bitmap = pks_format::bloom::build_bloom_bitmap(&refs, 10, 0);
            bt.write_all(&(bitmap.len() as u32).to_le_bytes())?;
            bt.write_all(&bitmap)?;
        }

        // idx v3 基表条目：[offset u64][block_len u32（bit31=overlaps，流式新块恒 0）]
        // [key_min i64][key_max i64]——v2 的 row_count 换 block_len（spec §4.4：
        // idx 内无 row_count，跳块靠 block_len；row_count 读侧从块帧头 O(1) 取）
        if let Some(idx) = self.idx.as_mut() {
            let block_len = (end - offset - 4) as u32; // 块尾 - 块首 - CRC 4B
            idx.write_all(&offset.to_le_bytes())?;
            idx.write_all(&block_len.to_le_bytes())?;
            idx.write_all(&key_min.to_le_bytes())?;
            idx.write_all(&key_max.to_le_bytes())?;
        }
        self.next_offset = end;
        self.blocks_written += 1;
        Ok(())
    }
}
