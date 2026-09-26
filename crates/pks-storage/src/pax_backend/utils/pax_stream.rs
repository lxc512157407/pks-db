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

use super::pax_io::{PAX_MAGIC, CompressionAlgo};
use super::pax_io_v5::{write_header_v5, write_pax_block_v5};

const PXI_MAGIC: &[u8; 4] = b"PXI1";
const PXI_VERSION: u32 = 2; // v2: 追加统计节（null_count + distinct_count per block per column）
/// PaxFileHeader 的打包尺寸（magic 4 + 4×u32 + reserved 12）
const PAX_HEADER_SIZE: usize = 32;

/// idx v2 统计节 magic
const PXS_MAGIC: u32 = 0x50585331; // "PXS1"

/// 流式 .pax 表 writer。
///
/// 用法：`create()` 开文件写头 → 逐行 `push_row()`（json! 行值，攒满
/// BLOCK_SIZE 即落盘一个块并清空 chunk 表）→ `finish()` 收尾（刷残余块 +
/// 尾 0x00 + fsync）。`total_rows` 必须精确——header 的 num_blocks 由它
/// 预计算（确定性生成器的行数先验已知），写完校验块数一致否则报错。
pub struct PaxStreamTableWriter {
    w: BufWriter<File>,
    idx: Option<BufWriter<File>>,
    entity: EntityDef,
    chunk: PaxTable,
    algo: CompressionAlgo,
    blocks_written: u32,
    expected_blocks: u32,
    /// 下一块在 .pax 中的起始偏移（idx 记账依赖块边界 flush 的真实文件位）
    next_offset: u64,
    /// .pax 本体路径（finish 时目录项 sync 用）
    path: std::path::PathBuf,
    /// idx v3 列统计节临时文件组（每列一个——列优先布局 [每列 num_blocks 条]，
    /// 流式按块写需按列分流；finish 时逐列 append 回 idx）。内存界=单块×列。
    stats_tmp: Vec<BufWriter<File>>,
    num_columns: usize,
    /// 统计节临时文件路径组（finish 时清理）
    stats_tmp_paths: Vec<std::path::PathBuf>,
    /// idx v3 bloom 条目流（按块序 [bitmap_len u32][bitmap]；索引列=主键）
    bloom_tmp: Option<BufWriter<File>>,
    /// bloom 临时文件路径
    bloom_tmp_path: std::path::PathBuf,
    /// 二十九期：聚类键（entity.cluster_by）。Some = push_row 行进缓冲、
    /// finish 时按该列排序后统一落块（bulk 聚类物化——zone map 收紧，
    /// 日期窗剪枝 8×）。None = 原流式直写。内存界 = 全表行（bulk 物化
    /// 场景；运行时增量聚类需 run-based 存储，登记未来）。
    cluster_by: Option<String>,
    /// 二十九期：聚类模式的行缓冲（push_row 暂存，finish 排序落块）
    cluster_rows: Vec<(i64, Vec<Value>)>,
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
            super::pax_io_v5::BLOCK_BYTES_DEFAULT,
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
        super::pax_io::sync_parent_dir(path);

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
            super::pax_io::sync_parent_dir(&path.with_extension("pax.idx"));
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
                "pax_stream::push_row: 行值必须是 JSON 对象",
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
                    format!(
                        "pax_stream: cluster buffer {} 行达上限 {}（聚类内存界=全表行；PKS_CLUSTER_BUFFER_MAX_ROWS 可调，更大规模需外部排序——BATCH-15 三十期/BATCH-49 登记）",
                        self.cluster_rows.len(),
                        cluster_buffer_cap()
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

    pub fn write_block(&mut self, block: crate::pax_backend::pax_blocks::PaxBlock) -> io::Result<()> {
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

    /// 收尾：刷残余 buffer 块 → 尾部 0x00（显式无聚类键）→ 追加统计节 → fsync。
    /// 校验实际块数 == 预计算块数（total_rows 传错 = 数据集损坏，立即暴露）。
    pub fn finish(mut self) -> io::Result<u32> {
        // 二十九期：聚类物化——缓冲行按 cluster_by 排序后灌回 chunk.buffer，
        // 走同一构块函数（排序键取行内该列 JSON 值：Number 按数值、String 按
        // 字典序；写侧排好 → 块级 min/max 收紧 → zone map 日期窗剪枝 8×）。
        if let Some(cb) = self.cluster_by.as_ref() {
            let col_idx = self
                .entity
                .fields
                .iter()
                .position(|f| &f.name == cb);
            let ci = col_idx.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("pax_stream: cluster_by 列 {cb} 不在实体字段"),
                )
            })?;
            self.cluster_rows.sort_by(|a, b| {
                let ka = a.1.get(ci).cloned().unwrap_or(Value::Null);
                let kb = b.1.get(ci).cloned().unwrap_or(Value::Null);
                json_num_or_str_cmp(&ka, &kb)
            });
            for (key, vec) in std::mem::take(&mut self.cluster_rows) {
                self.chunk.buffer.push((key, vec));
                if self.chunk.buffer.len() >= BLOCK_SIZE {
                    let block = PaxTable::build_block_from_values(
                        &self.chunk.buffer,
                        &self.chunk.field_names,
                        &self.chunk.field_types,
                    );
                    self.chunk.buffer.clear();
                    self.write_block(block)?;
                }
            }
        }
        // 残余 < BLOCK_SIZE 行：同一构块函数直出（与 push_row 攒满路径同源）
        if !self.chunk.buffer.is_empty() {
            let block = PaxTable::build_block_from_values(
                &self.chunk.buffer,
                &self.chunk.field_names,
                &self.chunk.field_types,
            );
            self.chunk.buffer.clear();
            self.write_block(block)?;
        }
        if self.blocks_written != self.expected_blocks {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "pax_stream: 块数不符——期望 {} 实写 {}（total_rows 传错？）",
                    self.expected_blocks, self.blocks_written
                ),
            ));
        }
        // v5 无聚类尾段（v1.13 裁决）——直接收尾数据区
        self.w.flush()?;
        self.w.get_ref().sync_data()?;

        // idx v3：统计节头（基表之后）→ bloom 条目 → 列统计节
        if let Some(mut idx) = self.idx.take() {
            // 统计节头：[num_indexed u32][col_ids u32 × num_indexed]
            // 缺省索引列 = 主键列（spec §4.4 v1.6）；物化路径恒主键第 0 列
            idx.write_all(&1u32.to_le_bytes())?;
            idx.write_all(&0u32.to_le_bytes())?;
            // bloom 条目：num_blocks × num_indexed——索引列（主键）位图实生成
            //（SipHash-1-3 双哈希 KM，10bit/key，附录 D.2 口径）
            if let Some(mut bt) = self.bloom_tmp.take() {
                bt.flush()?;
                bt.get_ref().sync_data()?;
                drop(bt);
                let bloom_bytes = std::fs::read(&self.bloom_tmp_path).unwrap_or_default();
                let mut rp = 0usize; // 顺序读游标（块序）
                for _ in 0..self.blocks_written {
                    if bloom_bytes.len() >= rp + 4 {
                        let blen = u32::from_le_bytes(
                            bloom_bytes[rp..rp + 4].try_into().unwrap(),
                        ) as usize;
                        idx.write_all(&[1u8])?;
                        idx.write_all(&(blen as u32).to_le_bytes())?;
                        idx.write_all(&bloom_bytes[rp + 4..rp + 4 + blen])?;
                        rp += 4 + blen;
                    } else {
                        idx.write_all(&[0u8])?; // 无位图兜底（降级 absent）
                    }
                }
            } else {
                for _ in 0..self.blocks_written {
                    idx.write_all(&[0u8])?;
                }
            }
            // 列统计节：[stat_cols u32][每列 num_blocks × [null u32][distinct u32]]
            idx.write_all(&(self.num_columns as u32).to_le_bytes())?;
            for (ci, mut stats) in self.stats_tmp.drain(..).enumerate() {
                stats.flush()?;
                stats.get_ref().sync_data()?;
                drop(stats);
                let sp = &self.stats_tmp_paths[ci];
                let bytes = std::fs::read(sp)?;
                if bytes.len() != self.blocks_written as usize * 8 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("idx v3 列{ci}统计条数不符：实写 {} 条", bytes.len() / 8),
                    ));
                }
                idx.write_all(&bytes)?;
                let _ = std::fs::remove_file(sp);
            }
            idx.flush()?;
            idx.get_ref().sync_data()?;
        }

        // 最终目录项钉住（create 时 sync 过，这里覆盖全生命周期写入完成态；
        // Windows 上目录句柄 sync 为 no-op，Linux 上保证写入持久）。
        super::pax_io::sync_parent_dir(&self.path);
        Ok(self.blocks_written)
    }

    /// 已写入块数（进度回报用）
    pub fn blocks_written(&self) -> u32 {
        self.blocks_written
    }

    /// 表实体定义（调用方复用 schema）
    pub fn entity(&self) -> &EntityDef {
        &self.entity
    }
}

/// 读取 .pax.idx：返回逐块 `(offset, row_count, key_min, key_max)`。
/// v2 文件另含统计节，调用方用 [`read_pax_idx_stats`] 获取聚合统计。
/// 文件不存在返回 None（惰性扫描方自行顺序解析）。
/// 返回类型是 .pax.idx 的公开磁盘布局（offset, row_count, key_min, key_max），
/// 引入别名会遮蔽四元组语义，维持原类型并豁免 type_complexity。
#[allow(clippy::type_complexity)]
pub fn read_pax_idx(path: &Path) -> io::Result<Option<Vec<(u64, u32, i64, i64)>>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() < 12 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pax.idx: 非法魔数",
        ));
    }
    let version = u32::from_le_bytes(
        bytes
            .get(4..8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的版本号"))?,
    );
    if version == 3 {
        return read_pax_idx_v3(&bytes, path);
    }
    if version != 1 && version != PXI_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pax.idx: unsupported version {version}"),
        ));
    }
    let count = u32::from_le_bytes(
        bytes
            .get(8..12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的条目数")
            })?,
    ) as usize;
    if bytes.len() < 12 + count * 28 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "pax.idx: 条目数与文件长度不符",
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = 12 + i * 28;
        let entry = (
            bytes
                .get(p..p + 8)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(u64::from_le_bytes),
            bytes
                .get(p + 8..p + 12)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .map(u32::from_le_bytes),
            bytes
                .get(p + 12..p + 20)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(i64::from_le_bytes),
            bytes
                .get(p + 20..p + 28)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(i64::from_le_bytes),
        );
        match entry {
            (Some(offset), Some(row_count), Some(key_min), Some(key_max)) => {
                out.push((offset, row_count, key_min, key_max));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pax.idx: 条目读取越界",
                ));
            }
        }
    }
    Ok(Some(out))
}

/// idx v3 解析（plan46 §4.4 v1.13）：头 28B → bloom 参数 11B → 基表 ×num_blocks
/// （offset/block_len/key_min/key_max）→ 统计节头 → bloom 条目（变长跳过）→ 列统计节。
/// 四元组的 row_count 在 v3 基表中不存在（spec：idx 内无 row_count）——从 .pax
/// 块帧头 O(1) 直读（row_count 在 crc+block_len 之后 = offset+8）。
fn read_pax_idx_v3(bytes: &[u8], idx_path: &Path) -> io::Result<Option<Vec<(u64, u32, i64, i64)>>> {
    if bytes.len() < 28 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx v3: 头截断"));
    }
    let num_blocks = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    // 基表起点 = 头 28B + bloom 参数 11B（stats_mode=3 时）
    let stats_mode = bytes[16];
    let mut pos = 28 + if stats_mode == 3 { 11 } else { 0 };
    let base_end = pos + num_blocks * 28;
    if bytes.len() < base_end {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx v3: 基表截断"));
    }
    // .pax 本体：row_count 直读源（v5 块帧 [crc][block_len][row_count] → offset+8）。
    // 路径推导不能用 with_extension（双后缀 .pax.idx 会被错误替换为 .pax.pax）
    let pax_path = idx_path
        .to_str()
        .and_then(|s| s.strip_suffix(".idx"))
        .map(Path::new)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "pax.idx v3: 非法 idx 路径"))?
        .to_path_buf();
    let pax = std::fs::read(&pax_path).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pax.idx v3 基表无 row_count，需读 .pax 块头：{e}"),
        )
    })?;
    let mut out = Vec::with_capacity(num_blocks);
    for i in 0..num_blocks {
        let p = pos + i * 28;
        let offset = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
        let block_len = u32::from_le_bytes(bytes[p + 8..p + 12].try_into().unwrap()) & 0x7FFF_FFFF;
        let key_min = i64::from_le_bytes(bytes[p + 12..p + 20].try_into().unwrap());
        let key_max = i64::from_le_bytes(bytes[p + 20..p + 28].try_into().unwrap());
        let rc_off = offset as usize + 8;
        if rc_off + 4 > pax.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("pax.idx v3 基表条目 {i} offset 越界 .pax"),
            ));
        }
        let row_count = u32::from_le_bytes(pax[rc_off..rc_off + 4].try_into().unwrap());
        out.push((offset, row_count, key_min, key_max));
    }
    let _ = base_end;
    Ok(Some(out))
}

/// idx v3 统计节聚合（v1.13 列统计节）：跳过基表/统计节头/bloom 条目（变长），
/// 解列统计节 [stat_cols][每列 num_blocks × (null u32, distinct u32)] 聚合。
#[allow(clippy::needless_range_loop)]
fn read_pax_idx_stats_v3(
    bytes: &[u8],
    num_blocks: usize,
    num_columns: usize,
) -> io::Result<Option<Vec<IdxColumnStats>>> {
    if bytes.len() < 28 {
        return Ok(None);
    }
    let nb = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    if nb != num_blocks {
        return Ok(None); // 与调用方上下文不符，降级
    }
    let stats_mode = bytes[16];
    let mut pos = 28 + if stats_mode == 3 { 11 } else { 0 };
    pos += nb * 28; // 基表
    if pos + 4 > bytes.len() {
        return Ok(None);
    }
    let num_indexed = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    pos += num_indexed * 4; // col_ids
    // bloom 条目变长跳过：num_blocks × num_indexed 条
    for _ in 0..nb * num_indexed {
        let Some(&present) = bytes.get(pos) else { return Ok(None) };
        pos += 1;
        if present != 0 {
            let Some(len_bytes) = bytes.get(pos..pos + 4) else { return Ok(None) };
            let bm_len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            pos += 4 + bm_len;
        }
    }
    // 列统计节
    let Some(stat_cols_b) = bytes.get(pos..pos + 4) else { return Ok(None) };
    let stat_cols = u32::from_le_bytes(stat_cols_b.try_into().unwrap()) as usize;
    pos += 4;
    if stat_cols != num_columns {
        return Ok(None); // 列数与 schema 不符，降级
    }
    if bytes.len() < pos + stat_cols * nb * 8 {
        return Ok(None);
    }
    let mut out = vec![IdxColumnStats::default(); num_columns];
    for stats in out.iter_mut() {
        for _ in 0..nb {
            let null = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
            let distinct = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap());
            pos += 8;
            stats.null_count += null as u64;
            stats.distinct_sum += distinct as u64;
            stats.blocks_with_stats += 1;
        }
    }
    Ok(Some(out))
}

/// idx v3 聚合统计（每列一份，按实体字段位索引）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdxColumnStats {
    /// 全表 null 数（含全 null 列贡献）
    pub null_count: u64,
    /// 跨块 distinct_count 求和（每块独立去重，跨块上界——Inexact）
    pub distinct_sum: u64,
    /// 本列有统计的块数（全 null 列 has=0，贡献为 0；供调试/校验）
    pub blocks_with_stats: u64,
}

/// 解析 idx v2 统计节，单遍聚合为每列汇总（不留逐块明细）。
/// v1 文件或统计节损坏 → None（降级，调用方按"无统计"处理，不报错）。
///
/// 统计节布局（在 12B 头 + count×28B 基表之后）：
/// `[PXS1 magic u32][mode u8][pad 3B][num_columns u32]`
/// mode=1（全量）: count × num_columns × `[has u8][null u64][distinct u64]`
///                 + has=1 时 `[tail_len u32][cv min][cv max]`
/// mode=2（精简）: count × num_columns × `[has u8][null u64][distinct u64]`
/// 统计节逐块解析：嵌套循环按块×列聚合，复杂度来自分支数（截断/占位/模式）。
#[allow(clippy::cognitive_complexity, clippy::type_complexity)]
/// 读 idx v3 bloom 条目：返回逐块位图（None = v1/无 bloom/损坏——降级恒不剪枝）。
/// 布局：头(28+11) → 基表 nb×28 → [num_indexed u32][col_ids] → bloom 条目
/// [present u8][len u32][bitmap]? × (nb×num_indexed)——只消费首索引列（主键）
pub fn read_pax_idx_blooms(path: &Path) -> Option<Vec<Vec<u8>>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 28 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return None;
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?) ;
    if version != 3 {
        return None;
    }
    let nb = u32::from_le_bytes(bytes[20..24].try_into().ok()?) as usize;
    let stats_mode = bytes[16];
    if stats_mode != 3 {
        return None;
    }
    let mut pos = 28 + 11 + nb * 28;
    let num_indexed = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
    pos += 4 + num_indexed * 4;
    let mut out = Vec::with_capacity(nb);
    for _ in 0..nb {
        // 首索引列（主键）的条目；其余索引列跳过（当前写侧恒单列）
        for ci in 0..num_indexed {
            let present = *bytes.get(pos)?;
            pos += 1;
            if present != 0 {
                let blen = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
                pos += 4;
                let bm = bytes.get(pos..pos + blen)?.to_vec();
                pos += blen;
                if ci == 0 {
                    out.push(bm);
                }
            } else if ci == 0 {
                out.push(Vec::new()); // absent → 恒不剪枝占位
            }
        }
    }
    if out.len() != nb {
        return None;
    }
    Some(out)
}

pub fn read_pax_idx_stats(
    path: &Path,
    num_blocks: usize,
    num_columns: usize,
) -> io::Result<Option<Vec<IdxColumnStats>>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() < 12 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return Ok(None); // 交给 read_pax_idx 报错；本函数只读统计节
    }
    let version = u32::from_le_bytes(
        bytes
            .get(4..8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的版本号"))?,
    );
    if version == 3 {
        return read_pax_idx_stats_v3(&bytes, num_blocks, num_columns);
    }
    if version < 2 {
        return Ok(None); // v1 无统计节
    }
    let count = u32::from_le_bytes(
        bytes
            .get(8..12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的条目数")
            })?,
    ) as usize;
    if count != num_blocks {
        return Ok(None); // 与文件头不一致，交 read_pax_idx 交叉校验
    }
    let base_end = 12 + count * 28;
    if bytes.len() < base_end + 12 {
        return Ok(None); // 统计节头都放不下
    }
    // 统计节头
    if u32::from_le_bytes(
        bytes
            .get(base_end..base_end + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的统计节 magic")
            })?,
    ) != PXS_MAGIC
    {
        return Ok(None); // 非 PXS1 magic——旧 v2 或损坏，降级
    }
    let mode = *bytes
        .get(base_end + 4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的 mode 字节"))?;
    let file_num_columns = u32::from_le_bytes(
        bytes
            .get(base_end + 8..base_end + 12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的列数")
            })?,
    ) as usize;
    if file_num_columns != num_columns {
        return Ok(None); // 列数与 schema 不符，降级
    }
    if mode != 1 && mode != 2 {
        return Ok(None);
    }

    let mut out = vec![IdxColumnStats::default(); num_columns];
    let mut pos = base_end + 12;
    for _b in 0..count {
        for stats in out.iter_mut() {
            let Some(&has) = bytes.get(pos) else {
                return Ok(None); // 截断
            };
            pos += 1;
            if has == 0 {
                if mode == 2 {
                    pos += 16; // 精简档 has=0 也有 16B 占位
                }
                continue;
            }
            if pos + 16 > bytes.len() {
                return Ok(None);
            }
            let null = u64::from_le_bytes(
                bytes
                    .get(pos..pos + 8)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "pax.idx: 截断的 null_count")
                    })?,
            );
            let distinct = u64::from_le_bytes(
                bytes
                    .get(pos + 8..pos + 16)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "pax.idx: 截断的 distinct_count",
                        )
                    })?,
            );
            pos += 16;
            stats.null_count += null;
            stats.distinct_sum += distinct;
            stats.blocks_with_stats += 1;
            if mode == 1 {
                if pos + 4 > bytes.len() {
                    return Ok(None);
                }
                let tail_len = u32::from_le_bytes(
                    bytes
                        .get(pos..pos + 4)
                        .and_then(|s| s.try_into().ok())
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "pax.idx: 截断的 cv tail_len",
                            )
                        })?,
                ) as usize;
                pos += 4 + tail_len; // 跳过 cv min/max（E2 落地时再解析）
                if pos > bytes.len() {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(out))
}

// ═══ R1（plan41-coverage-closure）：流式写入器生命周期 + idx 旁车 +
// read_pax_idx 边界 + v2 统计节 ═══
#[cfg(test)]
mod pax_stream_r1_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "st".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("pks_r1_{name}_{}", std::process::id()));
        p.set_extension("pax");
        p
    }

    #[test]
    fn stream_write_finish_roundtrip_with_idx() {
        let path = tmp("rt");
        let e = entity();
        let mut w = PaxStreamTableWriter::create(&path, &e, 100, CompressionAlgo::Lz4, true).unwrap();
        for i in 1..=100i64 {
            w.push_row(i, serde_json::json!({"id": i, "v": i * 2})).unwrap();
        }
        let blocks = w.finish().unwrap();
        assert_eq!(blocks, 1, "100 行 < BLOCK_SIZE 单块");
        // idx 旁车存在且可读：100 行块 (offset, 100, 1, 100)
        let idx_path = path.with_extension("pax.idx");
        let idx = read_pax_idx(&idx_path).unwrap().expect("idx 存在");
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].1, 100);
        assert_eq!(idx[0].2, 1);
        assert_eq!(idx[0].3, 100);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&idx_path);
        let _ = std::fs::remove_file(path.with_extension("pax.idx.stats.tmp"));
    }

    #[test]
    fn stream_declared_rows_mismatch_rejected() {
        let path = tmp("mis");
        let e = entity();
        // 声明 5000 行只写 3 行：finish 必须拒（InvalidData）
        let mut w = PaxStreamTableWriter::create(&path, &e, 5000, CompressionAlgo::None, false).unwrap();
        for i in 1..=3i64 {
            w.push_row(i, serde_json::json!({"id": i, "v": i})).unwrap();
        }
        let r = w.finish();
        assert!(r.is_err(), "声明与实写不符拒收");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn push_row_missing_field_fills_null_no_panic() {
        let path = tmp("null");
        let e = entity();
        let mut w = PaxStreamTableWriter::create(&path, &e, 2, CompressionAlgo::None, false).unwrap();
        // 缺 v 字段：补 Null 语义（与 insert_row 相同）
        w.push_row(1, serde_json::json!({"id": 1})).unwrap();
        // 非对象行：Err
        assert!(w.push_row(2, serde_json::json!([1, 2])).is_err());
        let _ = w.finish();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn blocks_written_counter_and_entity_access() {
        let path = tmp("meta");
        let e = entity();
        let mut w = PaxStreamTableWriter::create(&path, &e, 5, CompressionAlgo::Zstd, false).unwrap();
        assert_eq!(w.blocks_written(), 0);
        assert_eq!(w.entity().table_name, "st");
        for i in 1..=5i64 {
            w.push_row(i, serde_json::json!({"id": i, "v": i})).unwrap();
        }
        w.finish().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_pax_idx_missing_file_none_and_bad_magic_err() {
        let none = read_pax_idx(&tmp("nonexistent")).unwrap();
        assert!(none.is_none(), "缺文件 None（惰性扫描自行解析）");
        // 坏魔数：InvalidData
        let bad = tmp("bad");
        std::fs::write(bad.with_extension("pax.idx"), b"XXXXrest").unwrap();
        let r = read_pax_idx(&bad.with_extension("pax.idx"));
        assert!(r.is_err());
        let _ = std::fs::remove_file(bad.with_extension("pax.idx"));
    }

    #[test]
    fn read_pax_idx_stats_v1_or_missing_none() {
        // 缺文件 → None（不报错）
        let s = read_pax_idx_stats(&tmp("nostats"), 1, 2).unwrap();
        assert!(s.is_none());
        // 坏魔数 → None（降级不报错——与 read_pax_idx 的 Err 口径不同，锁定差异）
        let bad = tmp("badstats");
        std::fs::write(bad.with_extension("pax.idx"), b"YYYYpad").unwrap();
        let s = read_pax_idx_stats(&bad.with_extension("pax.idx"), 1, 2).unwrap();
        assert!(s.is_none(), "坏魔数降级 None");
        let _ = std::fs::remove_file(bad.with_extension("pax.idx"));
    }

    #[test]
    fn stream_multi_block_boundary() {
        // 跨块：2050 行 = 2×1024 + 尾 2 行
        let path = tmp("multi");
        let e = entity();
        let mut w = PaxStreamTableWriter::create(&path, &e, 2050, CompressionAlgo::Lz4, true).unwrap();
        for i in 1..=2050i64 {
            w.push_row(i, serde_json::json!({"id": i, "v": i % 97})).unwrap();
        }
        let blocks = w.finish().unwrap();
        assert_eq!(blocks, 3, "2050 行 = 2 满块 + 2 行尾块");
        let idx = read_pax_idx(&path.with_extension("pax.idx")).unwrap().unwrap();
        assert_eq!(idx.len(), 3);
        // 块间键域不重叠（全局升序单射）
        for w in idx.windows(2) {
            assert!(w[0].3 < w[1].2, "块键域不重叠");
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("pax.idx"));
        let _ = std::fs::remove_file(path.with_extension("pax.idx.stats.tmp"));
    }
}

// ========================================================================
// 第十四批 Wave-B：read_pax_idx 守卫族（缺失/魔数/版本/条目数失配）。
// ========================================================================
#[cfg(test)]
mod r26_idx_guards_tests {
    use super::*;

    /// 守卫四连 + 最小合法 v1 头（307-343）。
    #[test]
    fn r26_read_pax_idx_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.pax.idx");

        // 文件不存在 → Ok(None)（惰性扫描方自行顺序解析）
        assert!(read_pax_idx(&path).unwrap().is_none());

        // 魔数非法 → Err
        std::fs::write(&path, b"XXXX____XYZX").unwrap();
        let e = read_pax_idx(&path).expect_err("坏魔数应拒");
        assert!(e.to_string().contains("非法魔数"), "实际: {e}");

        // 版本不支持 → Err
        let mut b = b"PXI1".to_vec();
        b.extend_from_slice(&99u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &b).unwrap();
        let e = read_pax_idx(&path).expect_err("坏版本应拒");
        assert!(e.to_string().contains("unsupported version"), "实际: {e}");

        // 条目数与文件长度不符 → Err
        let mut b = b"PXI1".to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&999u32.to_le_bytes());
        std::fs::write(&path, &b).unwrap();
        let e = read_pax_idx(&path).expect_err("长度失配应拒");
        assert!(e.to_string().contains("条目数与文件长度不符"), "实际: {e}");

        // 最小合法 v1 头（零条目）→ Ok(Some(空))
        let mut b = b"PXI1".to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &b).unwrap();
        assert!(read_pax_idx(&path).unwrap().expect("Some").is_empty());
    }

    /// 手工构造 v2 统计节（mode 1 全量档）：头 12 + 条目 28 + PXS 头 12 +
    /// 块×列 (has+null+distinct+tail_len)。
    fn craft_v2_idx(mode: u8, has: u8) -> Vec<u8> {
        let mut b = b"PXI1".to_vec();
        b.extend_from_slice(&2u32.to_le_bytes()); // version 2
        b.extend_from_slice(&1u32.to_le_bytes()); // count 1
        b.extend_from_slice(&0u64.to_le_bytes()); // offset
        b.extend_from_slice(&3u32.to_le_bytes()); // row_count
        b.extend_from_slice(&1i64.to_le_bytes()); // key_min
        b.extend_from_slice(&9i64.to_le_bytes()); // key_max
        b.extend_from_slice(&PXS_MAGIC.to_le_bytes());
        b.push(mode);
        b.extend_from_slice(&[0u8; 3]); // 保留
        b.extend_from_slice(&1u32.to_le_bytes()); // num_columns
        b.push(has);
        if has == 1 {
            b.extend_from_slice(&2u64.to_le_bytes()); // null_count
            b.extend_from_slice(&5u64.to_le_bytes()); // distinct_count
            b.extend_from_slice(&0u32.to_le_bytes()); // cv tail_len（mode 1）
        } else if mode == 2 {
            b.extend_from_slice(&[0u8; 16]); // 精简档 has=0 占位
        }
        b
    }

    /// mode 1 全量档解析：null/distinct 聚合 + blocks_with_stats 记账。
    #[test]
    fn r27_idx_stats_mode1_parse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.pax.idx");
        std::fs::write(&path, craft_v2_idx(1, 1)).unwrap();
        let stats = read_pax_idx_stats(&path, 1, 1)
            .expect("解析应成功")
            .expect("统计节应存在");
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].null_count, 2);
        assert_eq!(stats[0].distinct_sum, 5);
        assert_eq!(stats[0].blocks_with_stats, 1);
    }

    /// mode 2 精简档（has=0 16B 占位）+ 七类降级守卫全 → Ok(None)。
    #[test]
    fn r27_idx_stats_mode2_and_degrade_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.pax.idx");

        // mode 2：has=0 → 占位跳过，无统计记账
        std::fs::write(&path, craft_v2_idx(2, 0)).unwrap();
        let stats = read_pax_idx_stats(&path, 1, 1).unwrap().expect("mode2 应解析");
        assert_eq!(stats[0].blocks_with_stats, 0);

        // v1（无统计节）→ None
        let mut b = b"PXI1".to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &b).unwrap();
        assert!(read_pax_idx_stats(&path, 0, 1).unwrap().is_none());

        // count 与 num_blocks 不符 → None
        std::fs::write(&path, craft_v2_idx(1, 1)).unwrap();
        assert!(read_pax_idx_stats(&path, 2, 1).unwrap().is_none());

        // 统计节头放不下（截断）→ None
        let full = craft_v2_idx(1, 1);
        std::fs::write(&path, &full[..full.len() - 8]).unwrap();
        assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

        // PXS magic 错 → None
        let mut b = craft_v2_idx(1, 1);
        let magic_off = 12 + 28;
        b[magic_off..magic_off + 4].copy_from_slice(&0x41585331u32.to_le_bytes());
        std::fs::write(&path, &b).unwrap();
        assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

        // num_columns 与 schema 不符 → None
        let mut b2 = craft_v2_idx(1, 1);
        let ncols_off = magic_off + 8;
        b2[ncols_off..ncols_off + 4].copy_from_slice(&7u32.to_le_bytes());
        std::fs::write(&path, &b2).unwrap();
        assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

        // mode 非法（3）→ None
        let mut b3 = craft_v2_idx(3, 0);
        b3[12 + 28 + 4] = 3;
        std::fs::write(&path, &b3).unwrap();
        assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());

        // has=1 但 16B 统计截断 → None
        let mut b4 = craft_v2_idx(1, 1);
        b4.truncate(b4.len() - 12);
        std::fs::write(&path, &b4).unwrap();
        assert!(read_pax_idx_stats(&path, 1, 1).unwrap().is_none());
    }
}


/// 聚类行缓冲上限（BATCH-49 评审防御）：默认 10_000_000 行，
/// `PKS_CLUSTER_BUFFER_MAX_ROWS` 覆盖。OnceLock 缓存——push_row 是逐行
/// 热路径，env::var 每行一次 syscall 不可接受。
fn cluster_buffer_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("PKS_CLUSTER_BUFFER_MAX_ROWS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(10_000_000)
    })
}

/// 二十九期：聚类排序键比较（Number 统一 f64 数值序；String 字典序；
/// 跨形态 Null 最小——与 zone map/比较语义一致）。仅物化排序用。
fn json_num_or_str_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    use Value::*;
    match (a, b) {
        (Null, Null) => Ordering::Equal,
        (Null, _) => Ordering::Less,
        (_, Null) => Ordering::Greater,
        (Number(x), Number(y)) => x
            .as_f64()
            .unwrap_or(f64::NAN)
            .partial_cmp(&y.as_f64().unwrap_or(f64::NAN))
            .unwrap_or(Ordering::Equal),
        (String(x), String(y)) => x.cmp(y),
        (Bool(x), Bool(y)) => x.cmp(y),
        // 跨形态：Number < String < Bool（与 serde_json 序列化稳定序一致，
        // 仅保证排序确定性——聚类语义要求同列同型，混合属脏数据）
        (Number(_), _) => Ordering::Less,
        (_, Number(_)) => Ordering::Greater,
        (String(_), _) => Ordering::Less,
        (_, String(_)) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

// ========================================================================
// BATCH-49 评审防御：聚类行缓冲上限（内存界=全表行，超限报错优于 OOM）。
// #[serial]：cap 经 OnceLock 进程级缓存，须由本测试首次触发读取——当前仓
// 无其它 cluster push_row 测试（无固化竞态），新增 cluster 测试时注意。
// ========================================================================
#[cfg(test)]
mod b49_cluster_cap_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn cluster_entity() -> EntityDef {
        EntityDef {
            table_name: "b49_cap".into(),
            cluster_by: Some("v".into()),
            fields: vec![
                FieldDef {
                    name: "pk".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[serial_test::serial]
    #[test]
    fn cluster_buffer_cap_rejects_overflow() {
        // unsafe 论证：#[serial] 保证无并行测试线程；产品代码只在 OnceLock
        // 初始化时读 env，本测试是首次触发（无固化竞态）
        unsafe { std::env::set_var("PKS_CLUSTER_BUFFER_MAX_ROWS", "2") };
        let dir = std::env::temp_dir().join("b49_cluster_cap");
        std::fs::create_dir_all(&dir).unwrap();
        let pax_path = dir.join("cap.pax");
        let entity = cluster_entity();
        let mut w =
            PaxStreamTableWriter::create(&pax_path, &entity, 8, CompressionAlgo::Lz4, false)
                .unwrap();
        let row = |k: i64| serde_json::json!({"pk": k, "v": k});
        w.push_row(1, row(1)).unwrap();
        w.push_row(2, row(2)).unwrap();
        let r3 = w.push_row(3, row(3));
        let err = r3.expect_err("第 3 行超 cap=2 必须报错（BATCH-49 防御）");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(
            err.to_string().contains("上限"),
            "错误须指明上限语义与可调 env: {err}"
        );
        unsafe { std::env::remove_var("PKS_CLUSTER_BUFFER_MAX_ROWS") };
        drop(w);
        let _ = std::fs::remove_file(&pax_path);
        let _ = std::fs::remove_file(pax_path.with_extension("pax.idx"));
    }
}
