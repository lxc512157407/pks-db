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
//! 旁车索引 `<table>.pax.idx`（v1）：逐块 `[offset u64][row_count u32]
//! [key_min i64][key_max i64]`，28B/块——供 plan36 S2 惰性扫描随机定位与
//! key 区间剪枝（列级 zone map 剪枝留给 idx v2 扩展，v1 先不解压跳块）。

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::Path;

use serde_json::Value;

use crate::columnar_store::BLOCK_SIZE;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::entity::EntityDef;

use super::pax_io::{PAX_MAGIC, PAX_VERSION, CompressionAlgo, write_pax_block_with};

const PXI_MAGIC: &[u8; 4] = b"PXI1";
const PXI_VERSION: u32 = 1;
/// PaxFileHeader 的打包尺寸（magic 4 + 4×u32 + reserved 12）
const PAX_HEADER_SIZE: usize = 32;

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
        // header（逐字段写，与 write_header 一致，避免 packed struct 引用 UB）
        w.write_all(PAX_MAGIC)?;
        w.write_all(&PAX_VERSION.to_le_bytes())?;
        w.write_all(&expected_blocks.to_le_bytes())?;
        w.write_all(&num_columns.to_le_bytes())?;
        w.write_all(&(BLOCK_SIZE as u32).to_le_bytes())?;
        w.write_all(&[0u8; 12])?; // reserved：无聚类键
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
            idx.write_all(PXI_MAGIC)?;
            idx.write_all(&PXI_VERSION.to_le_bytes())?;
            idx.write_all(&expected_blocks.to_le_bytes())?;
            idx.flush()?;
            // 旁车 idx 同钉目录项
            super::pax_io::sync_parent_dir(&path.with_extension("pax.idx"));
            Some(idx)
        } else {
            None
        };

        let names_bytes: usize = entity.fields.iter().map(|f| 4 + f.name.len()).sum();
        Ok(Self {
            w,
            idx,
            entity: entity.clone(),
            chunk: PaxTable::new(entity),
            algo,
            blocks_written: 0,
            expected_blocks,
            next_offset: (PAX_HEADER_SIZE + names_bytes) as u64,
            path: path.to_path_buf(),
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

    fn write_block(&mut self, block: crate::pax_backend::pax_blocks::PaxBlock) -> io::Result<()> {
        let offset = self.next_offset;
        let row_count = block.row_count as u32;
        let key_min = block.keys.iter().copied().min().unwrap_or(0);
        let key_max = block.keys.iter().copied().max().unwrap_or(0);

        write_pax_block_with(&mut self.w, &block, self.algo)?;
        self.w.flush()?; // 块边界 flush：stream_position 反映真实文件偏移（idx 记账依赖）
        let end = self.w.stream_position()?;

        if let Some(idx) = self.idx.as_mut() {
            idx.write_all(&offset.to_le_bytes())?;
            idx.write_all(&row_count.to_le_bytes())?;
            idx.write_all(&key_min.to_le_bytes())?;
            idx.write_all(&key_max.to_le_bytes())?;
        }
        self.next_offset = end;
        self.blocks_written += 1;
        Ok(())
    }

    /// 收尾：刷残余 buffer 块 → 尾部 0x00（显式无聚类键）→ fsync。
    /// 校验实际块数 == 预计算块数（total_rows 传错 = 数据集损坏，立即暴露）。
    pub fn finish(mut self) -> io::Result<u32> {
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
        self.w.write_all(&[0x00])?; // 聚类键 TLV：显式无键（与 write_cluster_trailer(None) 一致）
        self.w.flush()?;
        self.w.get_ref().sync_data()?;
        if let Some(mut idx) = self.idx.take() {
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

/// 读取 .pax.idx v1：返回逐块 `(offset, row_count, key_min, key_max)`。
/// 文件不存在返回 None（惰性扫描方自行顺序解析）。
pub fn read_pax_idx(path: &Path) -> io::Result<Option<Vec<(u64, u32, i64, i64)>>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() < 12 || &bytes[0..4] != PXI_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pax.idx: 非法魔数",
        ));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != PXI_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pax.idx: unsupported version {version}"),
        ));
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if bytes.len() < 12 + count * 28 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "pax.idx: 条目数与文件长度不符",
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = 12 + i * 28;
        out.push((
            u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap()),
            u32::from_le_bytes(bytes[p + 8..p + 12].try_into().unwrap()),
            i64::from_le_bytes(bytes[p + 12..p + 20].try_into().unwrap()),
            i64::from_le_bytes(bytes[p + 20..p + 28].try_into().unwrap()),
        ));
    }
    Ok(Some(out))
}
