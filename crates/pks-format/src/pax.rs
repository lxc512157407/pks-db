//! PAX 文件解析器（锚点①③④⑤⑦ + 错误路径全覆盖）
//!
//! 公共 API：
//! - `PaxFile::parse` — 解析 .pax 文件
//! - `Block::parse` — 解析单个块（CRC 校验）
//! - `ColumnFrame::parse` — 解析列帧（含所有 enc 解码）
//! - `visible_rows` — 三层删除合并

use crate::{
    constants::*,
    error::*,
    BitReader,
};

/// .pax 文件解析入口
pub struct PaxFile<'a> {
    pub header: FileHeader,
    pub column_names: Vec<String>,
    pub blocks_data: &'a [u8], // 块帧序列
}

/// 文件头（spec §4.1）
#[derive(Debug, Clone)]
pub struct FileHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub num_blocks: u32,
    pub num_columns: u32,
    pub block_rows: u32,
    pub block_bytes: u32,
    pub seq_low: u32,
    pub seq_high: u32,
    pub flags: u16,
}

impl<'a> PaxFile<'a> {
    /// 锚点①：文件级解析 —— magic + version 分流 → 32B/40B 头 → 列名节
    ///
    /// 演练发现 F1：预读长度不能写死 40B（v4=32B，v5=40B）。必须先读 32B 定 version 后再决定是否扩到 40B。
    pub fn parse_pax(data: &'a [u8]) -> PaxResult<Self> {
        if data.len() < 32 {
            return Err(PaxError::UnexpectedEof { context: "pax header (need 32B to read version)" });
        }
        let magic: [u8; 4] = data[0..4].try_into().unwrap();
        if &magic != MAGIC {
            return Err(PaxError::InvalidMagic(magic));
        }
        let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
        match version {
            4 => {}
            5 => {
                if data.len() < 40 {
                    return Err(PaxError::UnexpectedEof { context: "pax v5 header (need 40B)" });
                }
            }
            v => return Err(PaxError::UnsupportedVersion(v)),
        }
        let num_blocks = u32::from_le_bytes(data[8..12].try_into().unwrap());
        let num_columns = u32::from_le_bytes(data[12..16].try_into().unwrap());
        let block_rows = u32::from_le_bytes(data[16..20].try_into().unwrap());
        let block_bytes = u32::from_le_bytes(data[20..24].try_into().unwrap());

        let (seq_low, seq_high, flags) = if version >= 5 {
            (
                u32::from_le_bytes(data[28..32].try_into().unwrap()),
                u32::from_le_bytes(data[32..36].try_into().unwrap()),
                u16::from_le_bytes(data[36..38].try_into().unwrap()),
            )
        } else {
            (0, 0, 0)
        };

        // 列名节：紧跟头，每个 [len:u32][name:utf8]
        let mut pos = if version >= 5 { 40 } else { 32 };
        let mut column_names = Vec::with_capacity(num_columns as usize);
        for _ in 0..num_columns {
            if pos + 4 > data.len() {
                return Err(PaxError::UnexpectedEof { context: "column name length" });
            }
            let name_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            if pos + name_len > data.len() {
                return Err(PaxError::UnexpectedEof { context: "column name data" });
            }
            let name = std::str::from_utf8(&data[pos..pos + name_len])
                .map_err(|_| PaxError::InvalidUtf8 { context: "column name" })?;
            column_names.push(name.to_string());
            pos += name_len;
        }

        Ok(Self {
            header: FileHeader { magic, version, num_blocks, num_columns, block_rows, block_bytes, seq_low, seq_high, flags },
            column_names,
            blocks_data: &data[pos..],
        })
    }

    pub fn block_count(&self) -> usize {
        self.header.num_blocks as usize
    }

    /// 锚点②：块级解析 —— 遍历块帧，跳块，读 block_len + mask bit31
    pub fn iter_blocks(&self) -> Vec<PaxResult<Block>> {
        let mut out = Vec::with_capacity(self.header.num_blocks as usize);
        let mut offset = 0usize;
        for _ in 0..self.header.num_blocks {
            if offset >= self.blocks_data.len() {
                break;
            }
            match Block::parse(&self.blocks_data[offset..], offset as u64) {
                Ok((block, len)) => {
                    offset += len;
                    out.push(Ok(block));
                }
                Err(e) => {
                    out.push(Err(e));
                    break;
                }
            }
        }
        out
    }
}

impl FileHeader {
    /// seq 拼接：seq_low + seq_high → u64（v5 恒 high=0）
    pub fn seq_u64(&self) -> u64 {
        ((self.seq_high as u64) << 32) | self.seq_low as u64
    }
}

/// 锚点②：seq 配对校验 + num_blocks 配对校验（open 时）
///
/// 演练发现 F2 相关：配对不等必须响亮报错（不静默降级、不猜哪边是对的）。
pub fn check_pairing(header: &FileHeader, idx: &crate::idx::IdxFile) -> PaxResult<()> {
    let pax_seq = header.seq_u64();
    if idx.header.seq != pax_seq {
        return Err(PaxError::SeqMismatch { pax_seq, idx_seq: idx.header.seq });
    }
    if idx.header.num_blocks != header.num_blocks {
        return Err(PaxError::FormatViolation(format!(
            "num_blocks mismatch: .pax {} != .idx {}", header.num_blocks, idx.header.num_blocks)));
    }
    // v1.13：列统计节 stat_cols 恒 = num_columns（§4.4，open 配对时校验）
    if let Some(stats) = &idx.stats {
        if stats.column_stats.len() != header.num_columns as usize {
            return Err(PaxError::FormatViolation(format!(
                "idx stat_cols {} != .pax num_columns {}", stats.column_stats.len(), header.num_columns)));
        }
    }
    Ok(())
}

/// PHYS → 定宽字节数（附录 C；变长/嵌套类型返回 None）
pub fn phys_width(phys: u8) -> Option<u8> {
    match phys {
        PHYS_I64 | PHYS_F64 | PHYS_U64 | PHYS_TIME | PHYS_TIMESTAMP => Some(8),
        PHYS_I32 | PHYS_U32 | PHYS_DATE | PHYS_F32 | PHYS_IPV4 => Some(4),
        PHYS_I16 | PHYS_U16 => Some(2),
        PHYS_BOOL | PHYS_I4 | PHYS_I8 | PHYS_U8 => Some(1),
        PHYS_DEC128 | PHYS_UUID | PHYS_IPV6 | PHYS_POINT => Some(16),
        PHYS_MAC => Some(8),
        PHYS_RECT => Some(32),
        _ => None, // STR/BYTES/JSON/NESTED 变长
    }
}

/// 块帧（spec §4.2）
#[derive(Debug)]
pub struct Block {
    pub row_count: u32,
    pub keys: Vec<i64>,
    pub deleted: Vec<u8>, // 位图
    pub column_frames: Vec<ColumnFrame>, // 解析后的列帧（懒加载时可改为 & [u8]）
    data: Vec<u8>, // 原始块数据（含列帧），用于列帧解析
}

impl Block {
    /// 锚点②：块帧解析 —— CRC 校验 + keys + deleted 位图
    pub fn parse(data: &[u8], file_offset: u64) -> PaxResult<(Self, usize)> {
        if data.len() < 12 {
            return Err(PaxError::UnexpectedEof { context: "block header" });
        }
        let crc_stored = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let block_len = u32::from_le_bytes(data[4..8].try_into().unwrap());
        let row_count = u32::from_le_bytes(data[8..12].try_into().unwrap());

        // CRC 覆盖范围：从 block_len 字段到块尾（不含 CRC 自身 4B）
        let computed = crate::Crc32::new().checksum(&data[4..4 + block_len as usize]);
        if computed != crc_stored {
            return Err(PaxError::BlockCrcMismatch { block_offset: file_offset, expected: crc_stored, actual: computed });
        }

        let mut pos = 12usize;
        // keys: i64 × row_count
        let mut keys = Vec::with_capacity(row_count as usize);
        for _ in 0..row_count {
            let key = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
            keys.push(key);
            pos += 8;
        }
        // deleted 位图：⌈row_count/8⌉ 字节
        let del_len = (row_count as usize + 7) / 8;
        if pos + del_len > data.len() {
            return Err(PaxError::UnexpectedEof { context: "deleted bitmap" });
        }
        let deleted = data[pos..pos + del_len].to_vec();
        pos += del_len;

        // 列帧区域：截止到块尾（块尾 = 块首 + 4 + block_len）——不能划到切片尾，
        // 否则多块文件会把后续块的字节并进本块（演练抓到的跳块 bug）
        let block_end = 4 + block_len as usize;
        if data.len() < block_end {
            return Err(PaxError::UnexpectedEof { context: "block body (block_len exceeds data)" });
        }
        let column_data = data[pos..block_end].to_vec();

        // 返回块总长（含 CRC 4B）——调用方按此跳块
        Ok((Self { row_count, keys, deleted, column_frames: vec![], data: column_data }, block_end))
    }

    /// 锚点⑤：删除合并 —— visible_rows = ¬(块帧位图 ∪ 内存层 ∪ WAL)
    ///
    /// 演练发现 F2：公式把 key 集合（热区/WAL）与行号位图直接并集——中间必须有 key→row 映射步。
    /// 本函数接受已映射的行号索引。
    pub fn compute_visible_rows(&self, extra_deleted_rows: &[usize]) -> Vec<bool> {
        let mut visible = vec![true; self.row_count as usize];
        // 持久层：块帧 deleted 位图
        for (i, &byte) in self.deleted.iter().enumerate() {
            for bit in 0..8u8 {
                let row = i * 8 + bit as usize;
                if row >= self.row_count as usize {
                    break;
                }
                if byte & (1 << bit) != 0 {
                    visible[row] = false;
                }
            }
        }
        // 内存层 + WAL 层（已映射到行号）
        for &r in extra_deleted_rows {
            if r < self.row_count as usize {
                visible[r] = false;
            }
        }
        visible
    }

    /// 解析列帧
    pub fn parse_columns(&mut self, num_columns: usize) -> PaxResult<()> {
        let mut pos = 0usize;
        for _ in 0..num_columns {
            if pos >= self.data.len() {
                return Err(PaxError::UnexpectedEof { context: "column frame" });
            }
            let (frame, len) = ColumnFrame::parse(&self.data[pos..], self.row_count)?;
            self.column_frames.push(frame);
            pos += len;
        }
        Ok(())
    }
}

/// 列帧（spec §4.3）
#[derive(Debug)]
pub struct ColumnFrame {
    pub enc_tag: u8,
    pub data_count: u32,
    pub frame_len: u32,
    pub phys: u8,
    pub flags: u8,
    pub decoded: DecodedColumn,
}

/// 解码后的列数据
#[derive(Debug, Clone)]
pub enum DecodedColumn {
    I64(Vec<Option<i64>>),
    F64(Vec<Option<f64>>),
    F32(Vec<Option<f32>>),
    Bool(Vec<Option<bool>>),
    Str(Vec<Option<String>>),
    Bytes(Vec<Option<Vec<u8>>>),
    /// DEC128（scale 帧内自带，值 16B i128 位模式）
    Decimal { scale: u8, values: Vec<Option<i128>> },
    Vector { dim: u16, scalar: u8, data: Vec<Option<Vec<u8>>>, ivf: Option<Ivf> },
    List(Vec<Option<ListValue>>),
    Struct(Vec<Option<StructValue>>),
    // 其他类型可扩展
    Unsupported(String),
}

#[derive(Debug, Clone)]
pub struct Ivf {
    pub k: u16,
    pub centroids: Vec<f32>, // k × dim
    pub assignments: Vec<Option<u16>>, // 行号 → 桶号，0xFFFF = null
}

#[derive(Debug, Clone)]
pub struct ListValue {
    pub offsets: Vec<u32>, // data_count+1
    pub child: Box<DecodedColumn>,
}

#[derive(Debug, Clone)]
pub struct StructValue {
    pub fields: Vec<(String, DecodedColumn)>,
}

impl ColumnFrame {
    /// 锚点③：列帧级解析 —— 公共头 11B → enc_tag 分发 → flags 决定 validity → frame_len 一致性校验
    pub fn parse(data: &[u8], expected_rows: u32) -> PaxResult<(Self, usize)> {
        Self::parse_at(data, expected_rows, 0)
    }

    /// 带 depth 的内部入口——嵌套递归必须传 depth+1（否则深度计数被重置，恶意文件可绕过 32 上限）
    fn parse_at(data: &[u8], expected_rows: u32, depth: usize) -> PaxResult<(Self, usize)> {
        if data.len() < 11 {
            return Err(PaxError::UnexpectedEof { context: "column frame header" });
        }
        let enc_tag = data[0];
        let data_count = u32::from_le_bytes(data[1..5].try_into().unwrap());
        let frame_len = u32::from_le_bytes(data[5..9].try_into().unwrap());
        let phys = data[9];
        let flags = data[10];

        // 锚点⑥：退役 enc_tag 报错
        if (ENC_RETIRED_MIN..=ENC_RETIRED_MAX).contains(&enc_tag) {
            return Err(PaxError::UnknownEncoding { enc_tag, hint: "retired format (0-5)" });
        }
        if enc_tag > 14 {
            return Err(PaxError::UnknownEncoding { enc_tag, hint: "reserved (>14)" });
        }

        // 锚点③：附录 E 矩阵校验（v1.12 补全——逐格转录，演练初版只抄了部分组合）
        // 演练发现 F9：enc12(VECTOR) 帧的 phys 字段值 spec 未定义（附录 C 无 VECTOR PHYS 编号，
        // 附录 E 该行以"enc12 帧内声明"跳过 phys 列）——读侧放行任意 phys，scalar_type 帧内自描述。
        let valid_combo = match (phys, enc_tag) {
            // 定宽整型 I64/I32/U64/U32/I4/I8/I16/U8/U16：fixed/forbp/dict
            (0 | 2 | 3 | 4 | 12..=16, 6 | 8 | 9) => true,
            // DATE/TIME/TIMESTAMP：fixed/forbp/dict
            (5..=7, 6 | 8 | 9) => true,
            // F32/F64：fixed/dict/FLOAT_XOR
            (1 | 17, 6 | 9 | 10) => true,
            // DEC128：fixed/forbp/dict（v1.13 修——plan38 S1 实测收益锚
            // l_discount 16B→≤4bit、Q1 解压成本 84% 为大头；跨 crate 对拍首跑
            // 抓到附录 E 漏标与现网实现冲突，以实测为准放开）
            (9, 6 | 8 | 9) => true,
            // STR：var/dict/FSST
            (10, 7 | 9 | 11) => true,
            // BYTES：var/dict
            (11, 7 | 9) => true,
            // UUID/IPv4/IPv6/MAC：fixed/forbp/dict
            (18..=21, 6 | 8 | 9) => true,
            // POINT/RECT：fixed/dict（spec 裁决不做 forbp）
            (22 | 23, 6 | 9) => true,
            // JSON：var/dict
            (24, 7 | 9) => true,
            // NESTED：LIST/STRUCT
            (25, 13 | 14) => true,
            // VECTOR：phys 占位不校验（F9）
            (_, ENC_VECTOR) => true,
            _ => false,
        };
        if !valid_combo {
            return Err(PaxError::InvalidPhysEncCombo { phys, enc: enc_tag });
        }

        if data.len() < frame_len as usize {
            return Err(PaxError::UnexpectedEof { context: "column frame body" });
        }

        // 帧级一致性：data_count 必须等于调用方期望行数（块 row_count / LIST offsets[n] / STRUCT 父帧）
        if data_count != expected_rows {
            return Err(PaxError::FormatViolation(format!(
                "frame data_count {} != expected {} (block row_count / parent count)",
                data_count, expected_rows)));
        }

        let pos = 11usize;
        let decoded = match enc_tag {
            ENC_V4_FIXED => Self::decode_fixed(&data[pos..], phys, flags, data_count)?,
            ENC_V4_VAR => Self::decode_var(&data[pos..], phys, flags, data_count)?,
            ENC_FORBP => Self::decode_forbp(&data[pos..], phys, flags, data_count)?,
            ENC_DICT => Self::decode_dict(&data[pos..], flags, data_count)?,
            ENC_FLOAT_XOR => Self::decode_float_xor(&data[pos..], phys, flags, data_count)?,
            ENC_FSST => Self::decode_fsst(&data[pos..], data_count)?,
            ENC_VECTOR => Self::decode_vector(&data[pos..], flags, data_count)?,
            ENC_LIST | ENC_STRUCT => Self::decode_nested(&data[pos..], enc_tag, flags, data_count, depth)?,
            _ => DecodedColumn::Unsupported(format!("enc {} not implemented", enc_tag)),
        };

        Ok((Self { enc_tag, data_count, frame_len, phys, flags, decoded }, frame_len as usize))
    }

    // ---------- 解码器实现（锚点④）----------

    fn decode_fixed(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "fixed width" }); }
        let width = data[0] as usize;
        // width 字段与 phys 名义宽度一致性（DEC128 特例：数据区首 1B scale 前缀，width 仍 = 16）
        if Some(width as u8) != phys_width(phys) {
            return Err(PaxError::FormatViolation(format!(
                "v4-fixed width {} != phys {} nominal width {:?}",
                width, phys, phys_width(phys))));
        }
        let mut pos = 1usize;
        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let validity = if has_validity {
            let len = (count as usize + 7) / 8;
            if pos + len > data.len() { return Err(PaxError::UnexpectedEof { context: "validity" }); }
            let v = data[pos..pos + len].to_vec();
            pos += len;
            Some(v)
        } else { None };

        let expected_bytes = count as usize * width;
        if pos + expected_bytes > data.len() { return Err(PaxError::UnexpectedEof { context: "fixed data" }); }

        // 16B/32B 定宽（DEC128/UUID/IPv6/POINT/RECT）：原始字节输出；
        // DEC128 特例（附录 C PHYS 9）：数据区首 1B scale 前置，值 16B i128
        if width >= 16 {
            if phys == PHYS_DEC128 {
                // scale 前置【新旧格式歧义消解】（与 pks-storage 读臂同款）：
                // 存量迁移文件为无 scale 旧格式，flen 字节账目唯一可判——
                // 两解释的 zone_map 尾段尺寸恰差 1，{1,41} 无相邻对 → 至多一个
                // 合法。legacy 帧帧内无 scale，落 0（scale 权威在 schema 层）。
                let vals_len = count as usize * 16;
                let zm_new = data.len().saturating_sub(pos + 1 + vals_len);
                let zm_old = data.len().saturating_sub(pos + vals_len);
                let ok = |z: usize| z == 1 || z == 41;
                let (scale, scale_skip): (u8, usize) = if ok(zm_new) && !ok(zm_old) {
                    let s = data[pos];
                    if s > 38 { return Err(PaxError::FormatViolation(format!("DEC128 scale {} > 38", s))); }
                    (s, 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (0, 0)
                } else {
                    return Err(PaxError::FormatViolation(format!(
                        "DEC128 帧尾账目双解释均不合法 (zm_new={zm_new}, zm_old={zm_old})——帧损坏")));
                };
                pos += scale_skip;
                let vbytes = vals_len;
                if pos + vbytes > data.len() { return Err(PaxError::UnexpectedEof { context: "dec128 values" }); }
                let mut values: Vec<Option<i128>> = Vec::with_capacity(count as usize);
                for i in 0..count as usize {
                    let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                    values.push(if is_null { None } else {
                        Some(i128::from_le_bytes(data[pos + i * 16..pos + (i + 1) * 16].try_into().unwrap()))
                    });
                }
                return Ok(DecodedColumn::Decimal { scale, values });
            }
            let mut result: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(data[pos + i * width..pos + (i + 1) * width].to_vec())
                });
            }
            return Ok(DecodedColumn::Bytes(result));
        }

        // 浮点 phys 先分流（F32/F64 的 IEEE 位模式保真——NaN payload roundtrip 依赖）
        if phys == PHYS_F64 {
            let mut result: Vec<Option<f64>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(f64::from_bits(u64::from_le_bytes(data[pos + i*8..pos + i*8 + 8].try_into().unwrap())))
                });
            }
            return Ok(DecodedColumn::F64(result));
        }
        if phys == PHYS_F32 {
            let mut result: Vec<Option<f32>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(f32::from_bits(u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap())))
                });
            }
            return Ok(DecodedColumn::F32(result));
        }
        if phys == PHYS_BOOL {
            let mut result: Vec<Option<bool>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else { Some(data[pos + i] != 0) });
            }
            return Ok(DecodedColumn::Bool(result));
        }
        let mut result: Vec<Option<i64>> = Vec::with_capacity(count as usize);
        // 有符号 phys 符号扩展；无符号 phys 零扩展（位模式保真进 i64）
        let signed = matches!(phys, PHYS_I64 | PHYS_I32 | PHYS_I16 | PHYS_I8 | PHYS_I4);
        for i in 0..count as usize {
            let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
            if is_null {
                result.push(None);
            } else {
                let val = match (width, signed) {
                    (1, true) => data[pos + i] as i8 as i64,
                    (1, false) => data[pos + i] as i64,
                    (2, true) => i16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as i64,
                    (2, false) => u16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as i64,
                    (4, true) => i32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()) as i64,
                    (4, false) => u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()) as i64,
                    (8, _) => i64::from_le_bytes(data[pos + i*8..pos + i*8 + 8].try_into().unwrap()),
                    _ => return Err(PaxError::FormatViolation(format!("invalid fixed width {}", width))),
                };
                result.push(Some(val));
            }
        }
        Ok(DecodedColumn::I64(result))
    }
    fn decode_var(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // VAR zstd 扩展位（BATCH-13 存储层扩展）：声明式拒绝（见 PaxError::VarZstdUnsupported）
        if flags & crate::constants::FLAG_VAR_ZSTD != 0 {
            return Err(PaxError::VarZstdUnsupported);
        }
        // offsets（spec §4.3.0b/§4.3.4 统一口径）：[base: u32] + varint × data_count
        // → data_count+1 个 offset，值 i = bytes[offsets[i]..offsets[i+1]]
        if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "var offsets base" }); }
        let base = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let mut pos = 4usize;
        let mut offsets = Vec::with_capacity(count as usize + 1);
        offsets.push(base);
        for _ in 0..count {
            let (delta, used) = crate::varint_u32_from_slice(&data[pos..])
                .map_err(|_| PaxError::UnexpectedEof { context: "var offsets delta" })?;
            pos += used;
            let next = offsets.last().unwrap().checked_add(delta)
                .ok_or_else(|| PaxError::VarintOverflow)?;
            offsets.push(next);
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "var validity" }); }
            pos += vlen;
        }
        let validity = if has_validity {
            let vlen = (count as usize + 7) / 8;
            Some(&data[pos - vlen..pos])
        } else { None };

        // bytes 载荷：总长 = offsets.last()（最后一个 offset = 总字节数）
        let total = *offsets.last().ok_or_else(|| PaxError::UnexpectedEof { context: "var offsets empty" })? as usize;
        if pos + total > data.len() { return Err(PaxError::UnexpectedEof { context: "var bytes payload" }); }
        let payload = &data[pos..pos + total];

        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
            if is_null {
                result.push(None);
            } else {
                let s = &payload[offsets[i] as usize..offsets[i + 1] as usize];
                result.push(Some(String::from_utf8_lossy(s).to_string()));
            }
        }
        match phys {
            PHYS_BYTES => {
                // BYTES 原始字节输出（不 lossy）
                let mut raw: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
                for i in 0..count as usize {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    raw.push(if is_null { None } else {
                        Some(payload[offsets[i] as usize..offsets[i + 1] as usize].to_vec())
                    });
                }
                Ok(DecodedColumn::Bytes(raw))
            }
            _ => Ok(DecodedColumn::Str(result)), // STR/JSON 文本
        }
    }

    fn decode_forbp(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // base（phys 名义宽度 LE，最大 16B u128——DEC128×forbp v1.13 放开后
        // base 突破 u64，修复 shift overflow）+ bit_width(1) + validity? + packed
        let base_w = phys_width(phys).ok_or_else(|| PaxError::FormatViolation(format!(
            "forbp phys {} has no nominal width", phys)))? as usize;
        if data.len() < base_w + 1 { return Err(PaxError::UnexpectedEof { context: "forbp base" }); }
        let mut base: u128 = 0;
        for (i, &b) in data[..base_w].iter().enumerate() {
            base |= (b as u128) << (8 * i);
        }
        let bit_width = data[base_w];
        if bit_width as usize > base_w * 8 {
            return Err(PaxError::FormatViolation(format!(
                "forbp bit_width {} exceeds phys width {} bits", bit_width, base_w * 8)));
        }
        let mut pos = base_w + 1;

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let vlen_c = if has_validity { (count as usize + 7) / 8 } else { 0 };
        let packed_len_c = (count as usize * bit_width as usize + 7) / 8;

        // DEC128×forbp scale 前置【新旧格式歧义消解】（与 pks-storage 读臂同款）：
        // 存量迁移文件为无 scale 旧格式——flen 字节账目唯一可判，两解释的
        // zone_map 尾段尺寸恰差 1，{1,41} 无相邻对 → 至多一个合法。
        // legacy 帧帧内无 scale，落 0（scale 权威在 schema 层，P2x 回填）。
        let (dec_scale, scale_skip): (u8, usize) = if phys == PHYS_DEC128 {
            let zm_new = data.len().saturating_sub(pos + 1 + vlen_c + packed_len_c);
            let zm_old = data.len().saturating_sub(pos + vlen_c + packed_len_c);
            let ok = |z: usize| z == 1 || z == 41;
            if ok(zm_new) && !ok(zm_old) {
                let s = data[pos];
                if s > 38 { return Err(PaxError::FormatViolation(format!("DEC128 scale {} > 38", s))); }
                (s, 1)
            } else if ok(zm_old) && !ok(zm_new) {
                (0, 0)
            } else {
                return Err(PaxError::FormatViolation(format!(
                    "DEC128 forbp 帧尾账目双解释均不合法 (zm_new={zm_new}, zm_old={zm_old})——帧损坏")));
            }
        } else { (0, 0) };
        pos += scale_skip;

        let vbitmap = if has_validity {
            if pos + vlen_c > data.len() { return Err(PaxError::UnexpectedEof { context: "forbp validity" }); }
            let v = data[pos..pos + vlen_c].to_vec();
            pos += vlen_c;
            Some(v)
        } else { None };

        // packed 位流：每值低 bit_width 位，LSB-first 跨字节连续，总长 ⌈n×bw/8⌉
        let packed_len = packed_len_c;
        if pos + packed_len > data.len() { return Err(PaxError::UnexpectedEof { context: "forbp packed" }); }
        let mut br = BitReader::new(&data[pos..pos + packed_len]);

        let is_null = |i: usize| vbitmap.as_ref().map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
        // DEC128（16B base）：值 = base+delta 为 128 位补码位模式 → Decimal
        //（scale 帧内不携带——DEC128×forbp 的 scale 由 schema 层承载，P2x 回填，
        //  v1.13 勘误注；与 fixed 帧的帧内 scale 槽不同）
        if base_w == 16 {
            let mut values: Vec<Option<i128>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                if is_null(i) { values.push(None); continue; }
                let d = if bit_width == 0 { 0u128 } else { br.read_bits(bit_width)? as u128 };
                values.push(Some(base.wrapping_add(d) as i128));
            }
            return Ok(DecodedColumn::Decimal { scale: dec_scale, values });
        }
        let mut result: Vec<Option<i64>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if is_null(i) { result.push(None); continue; }
            let d = if bit_width == 0 { 0u64 } else { br.read_bits(bit_width)? };
            result.push(Some((base as u64).wrapping_add(d) as i64));
        }
        Ok(DecodedColumn::I64(result))
    }

    fn decode_dict(data: &[u8], flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // codebook: distinct(4B) + entries...
        if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "dict distinct" }); }
        let distinct = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let mut pos = 4usize;
        let mut symbols: Vec<String> = Vec::new();
        for _ in 0..distinct {
            if pos + 1 > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codebook entry" }); }
            let len = data[pos] as usize; pos += 1;
            if pos + len > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codebook bytes" }); }
            let sym = String::from_utf8(data[pos..pos+len].to_vec())
                .map_err(|_| PaxError::InvalidUtf8 { context: "dict symbol" })?;
            symbols.push(sym);
            pos += len;
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            pos += (count as usize + 7) / 8;
        }

        // codes width: distinct≤256→u8, ≤65536→u16, else u32
        let code_width = if distinct <= 256 { 1 } else if distinct <= 65536 { 2 } else { 4 };
        let codes_len = count as usize * code_width;
        if pos + codes_len > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codes" }); }

        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let code = match code_width {
                1 => data[pos + i] as u32,
                2 => u16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as u32,
                _ => u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()),
            };
            if code == 0 {
                result.push(None);
            } else if code as usize - 1 < symbols.len() {
                result.push(Some(symbols[(code - 1) as usize].clone()));
            } else {
                result.push(None); // Invalid code
            }
        }
        Ok(DecodedColumn::Str(result))
    }

    /// FLOAT_XOR 解码 —— 逐值解码，非跳过
    ///
    /// 演练发现：xorpacked 位流必须逐值解析，不能按 frame_len 反推跳过。
    /// 每个值 = [前导零计数(leading_width 位)][meaningful 长(6 位)][meaningful bits]。
    /// 0 值特殊码：前导零全 1 + meaningful 长 0 → value = prev。
    fn decode_float_xor(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "float_xor base" }); }
        let width = if phys == PHYS_F64 { 8 } else { 4 };
        let base = if width == 8 {
            f64::from_le_bytes(data[0..8].try_into().unwrap())
        } else {
            f32::from_le_bytes(data[0..4].try_into().unwrap()) as f64
        };
        let leading_width = data[width];
        // 演练发现 F8：spec 未写死 leading_width 值域——按最严解释：
        // f64 ≤63 / f32 ≤31（前导零上限）；=0 且 count>1 非法（无位可存计数）
        let max_lw: u8 = if width == 8 { 63 } else { 31 };
        if leading_width > max_lw || (leading_width == 0 && count > 1) {
            return Err(PaxError::FormatViolation(format!(
                "FLOAT_XOR leading_width {} invalid (max {} for {}B floats, 0 only when single value)",
                leading_width, max_lw, width)));
        }
        let mut pos = width + 1usize;

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "float_xor validity" }); }
            // 跳过 validity，读 xorpacked
            pos += vlen;
        }

        // xorpacked 区域：逐值解码
        let xorpacked = &data[pos..];
        let mut br = BitReader::new(xorpacked);
        let mut result: Vec<Option<f64>> = Vec::with_capacity(count as usize);
        let mut prev = base;

        // 第一值已在 base 中
        result.push(Some(base));

        // 其余 n-1 值
        for _ in 1..count as usize {
            let lz = br.read_bits(leading_width)? as u64;
            let mlen = br.read_bits(6)? as u64;
            let all_ones = (1u64 << leading_width) - 1;

            let value = if lz == all_ones && mlen == 0 {
                prev // XOR=0，复位前值
            } else {
                let meaningful = br.read_bits(mlen as u8)?;
                // F32 帧 XOR 域是 32 位宽——prev 的 f64 位模式（含数值转换引入的
                // 双宽形态）必须先回到 32 位帧域再 XOR（batch-2 跨实现对拍实证：
                // f32 位流经 f64 中转后 lz/ml 语义漂移，逐位不相等）
                let total_bits = (if width == 8 { 64u64 } else { 32u64 })
                    .saturating_sub(lz)
                    .saturating_sub(mlen);
                let xor_val = meaningful << total_bits;
                let prev_bits = if width == 8 {
                    prev.to_bits()
                } else {
                    (prev as f32).to_bits() as u64
                };
                let new_bits = prev_bits ^ xor_val;
                // 位重解释必须 from_bits——`as f64` 是数值转换，会毁掉 NaN payload（演练抓到的真 bug）
                let new = if width == 8 {
                    f64::from_bits(new_bits)
                } else {
                    f32::from_bits(new_bits as u32) as f64
                };
                prev = new;
                new
            };
            result.push(Some(value));
        }

        Ok(DecodedColumn::F64(result))
    }

    /// FSST 解码 —— ref_stream 必须逐引用解析（演练发现 F-FSST：不能假设长度 = data_count）
    fn decode_fsst(data: &[u8], count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "fsst sym_count" }); }
        let sym_count = data[0];
        if sym_count > 254 {
            return Err(PaxError::FsstSymCountExceeded { sym_count });
        }
        let mut pos = 1usize;

        // 解析符号表
        let mut symbols: Vec<Vec<u8>> = Vec::new();
        for _ in 0..sym_count {
            if pos >= data.len() { return Err(PaxError::UnexpectedEof { context: "fsst sym_len" }); }
            let len = data[pos]; pos += 1;
            if len == 0 || len > 8 {
                return Err(PaxError::FsstSymLenInvalid { sym_len: len });
            }
            if pos + len as usize > data.len() { return Err(PaxError::UnexpectedEof { context: "fsst sym_bytes" }); }
            symbols.push(data[pos..pos + len as usize].to_vec());
            pos += len as usize;
        }

        // ref_stream：逐引用解析（演练发现 F3：不能用定长 data_count 跳过——转义使流变长）
        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        let mut decoded_count = 0usize;
        while decoded_count < count as usize && pos < data.len() {
            let b = data[pos]; pos += 1;
            let value_bytes: Vec<u8> = if b == 0xFF {
                // null 哨兵：直接置 null，不查符号表
                result.push(None);
                decoded_count += 1;
                continue;
            } else if b == 0x00 {
                // 转义：后跟 1 字节原文（v1.6 写死 FSST 论文语义）
                if pos >= data.len() { return Err(PaxError::UnexpectedEof { context: "fsst escape literal" }); }
                let literal = data[pos]; pos += 1;
                vec![literal]
            } else {
                // 符号引用：1-indexed，sym_i = 引用流索引 i
                let idx = b as usize;
                if idx == 0 || idx > symbols.len() {
                    return Err(PaxError::FormatViolation(format!(
                        "FSST ref 0x{:02x} out of symbol range 1..={}", b, symbols.len())));
                }
                symbols[idx - 1].clone()
            };
            let s = String::from_utf8(value_bytes)
                .map_err(|_| PaxError::InvalidUtf8 { context: "fsst value" })?;
            result.push(Some(s));
            decoded_count += 1;
        }
        if decoded_count < count as usize {
            return Err(PaxError::UnexpectedEof { context: "fsst ref_stream (fewer values than data_count)" });
        }
        Ok(DecodedColumn::Str(result))
    }

    fn decode_vector(data: &[u8], flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.len() < 3 { return Err(PaxError::UnexpectedEof { context: "vector dim/scalar" }); }
        let dim = u16::from_le_bytes(data[0..2].try_into().unwrap());
        let scalar = data[2];
        if scalar > 2 { return Err(PaxError::VectorScalarTypeInvalid { scalar_type: scalar }); }
        let mut pos = 3usize;

        // quant（仅 f8）：per-dim 8B——演练发现 F4：spec 未写死拆分，按 [scale:f32][zero_point:f32] 实现
        if scalar == 2 {
            let qlen = dim as usize * 8;
            if pos + qlen > data.len() { return Err(PaxError::UnexpectedEof { context: "vector quant" }); }
            pos += qlen;
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let validity = if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "vector validity" }); }
            let v = &data[pos..pos + vlen];
            pos += vlen;
            Some(v)
        } else { None };

        // payload：平铺向量数据，逐行物化
        let elem_size = match scalar { 0 => 4, 1 => 2, 2 => 1, _ => unreachable!() };
        let row_bytes = dim as usize * elem_size;
        let payload_len = count as usize * row_bytes;
        if pos + payload_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector payload" }); }
        let mut rows: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
            if is_null {
                rows.push(None);
            } else {
                rows.push(Some(data[pos + i * row_bytes..pos + (i + 1) * row_bytes].to_vec()));
            }
        }
        pos += payload_len;

        // ivf 可选节（flags.bit1）：k + centroids(k×dim×f32) + assignments(n×u16, 0xFFFF=null)
        let ivf = if flags & FLAG_HAS_IVF != 0 {
            if pos + 2 > data.len() { return Err(PaxError::UnexpectedEof { context: "vector ivf k" }); }
            let k = u16::from_le_bytes(data[pos..pos+2].try_into().unwrap());
            pos += 2;
            let cent_len = k as usize * dim as usize * 4;
            if pos + cent_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector centroids" }); }
            let mut centroids = Vec::with_capacity(k as usize * dim as usize);
            for j in 0..k as usize * dim as usize {
                let off = pos + j * 4;
                centroids.push(f32::from_le_bytes(data[off..off+4].try_into().unwrap()));
            }
            pos += cent_len;
            let a_len = count as usize * 2;
            if pos + a_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector assignments" }); }
            let mut assignments = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = pos + i * 2;
                let a = u16::from_le_bytes(data[off..off+2].try_into().unwrap());
                assignments.push(if a == 0xFFFF { None } else { Some(a) });
            }
            pos += a_len;
            Some(Ivf { k, centroids, assignments })
        } else { None };

        let _ = pos;
        Ok(DecodedColumn::Vector { dim, scalar, data: rows, ivf })
    }

    /// 锚点⑦：嵌套帧解析 —— LIST/STRUCT 递归，深度计数
    ///
    /// LIST：[list_offsets: base+varint×n][validity?][子列帧×1][zone_map(恒 0)]
    /// STRUCT：[field_count][字段名节][validity?][子列帧×field_count][zone_map(恒 0)]
    /// 子列帧 = 完整列帧（含公共头 11B），递归调用 ColumnFrame::parse——真递归非跳过。
    fn decode_nested(data: &[u8], enc_tag: u8, flags: u8, count: u32, depth: usize) -> PaxResult<DecodedColumn> {
        if depth >= MAX_NESTED_DEPTH {
            return Err(PaxError::NestedDepthExceeded { depth, max: MAX_NESTED_DEPTH });
        }

        if enc_tag == ENC_LIST {
            // list_offsets（spec §4.3.4）：[base: u32][deltas: varint × data_count] → n+1 个 offset
            if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "list base" }); }
            let base = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let mut pos = 4usize;
            let mut offsets = Vec::with_capacity(count as usize + 1);
            offsets.push(base);
            for _ in 0..count {
                let (delta, used) = crate::varint_u32_from_slice(&data[pos..])
                    .map_err(|_| PaxError::UnexpectedEof { context: "list offsets delta" })?;
                pos += used;
                let next = offsets.last().unwrap().checked_add(delta)
                    .ok_or_else(|| PaxError::VarintOverflow)?;
                offsets.push(next);
            }
            if offsets.len() != count as usize + 1 {
                return Err(PaxError::ListOffsetsLenMismatch {
                    expected: count as usize + 1,
                    actual: offsets.len(),
                });
            }

            // validity?（行级 null：整个列表缺失）
            let has_validity = flags & FLAG_HAS_VALIDITY != 0;
            let validity = if has_validity {
                let vlen = (count as usize + 7) / 8;
                if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "list validity" }); }
                let v = &data[pos..pos + vlen];
                pos += vlen;
                Some(v)
            } else { None };

            // 子列帧 ×1（完整列帧，递归解析）
            // 子帧 data_count = offsets[n] = 所有列表长度之和
            let expected_child_count = *offsets.last().unwrap();
            let (child_frame, _used) = Self::parse_at(&data[pos..], expected_child_count, depth + 1)?;
            if child_frame.data_count != expected_child_count {
                return Err(PaxError::ListOffsetsLenMismatch {
                    expected: expected_child_count as usize,
                    actual: child_frame.data_count as usize,
                });
            }

            // zone_map 恒 has_stats=0（1B）——已在 frame 边界内，不消费解析器状态

            let rows: Vec<Option<ListValue>> = (0..count as usize)
                .map(|i| {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    if is_null { None } else { Some(ListValue { offsets: offsets.clone(), child: Box::new(child_frame.decoded.clone()) }) }
                })
                .collect();
            Ok(DecodedColumn::List(rows))
        } else {
            // STRUCT
            if data.len() < 2 { return Err(PaxError::UnexpectedEof { context: "struct field_count" }); }
            let field_count = u16::from_le_bytes(data[0..2].try_into().unwrap());
            if field_count == 0 { return Err(PaxError::StructFieldCountZero); }
            let mut pos = 2usize;

            // 字段名节（4.1.2 同款），字段名唯一（重复报错）
            let mut names: Vec<String> = Vec::with_capacity(field_count as usize);
            for _ in 0..field_count {
                if pos + 4 > data.len() { return Err(PaxError::UnexpectedEof { context: "struct name_len" }); }
                let name_len = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + name_len > data.len() { return Err(PaxError::UnexpectedEof { context: "struct name" }); }
                let name = String::from_utf8(data[pos..pos+name_len].to_vec())
                    .map_err(|_| PaxError::InvalidUtf8 { context: "struct field name" })?;
                pos += name_len;
                if names.contains(&name) {
                    return Err(PaxError::DuplicateFieldName(name));
                }
                names.push(name);
            }

            // validity?
            let has_validity = flags & FLAG_HAS_VALIDITY != 0;
            let validity = if has_validity {
                let vlen = (count as usize + 7) / 8;
                if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "struct validity" }); }
                let v = &data[pos..pos + vlen];
                pos += vlen;
                Some(v)
            } else { None };

            // 子列帧 × field_count——所有子帧 data_count 恒等本帧（STRUCT 每行同构）
            let mut fields: Vec<(String, DecodedColumn)> = Vec::with_capacity(field_count as usize);
            for _ in 0..field_count {
                let (sub, used) = Self::parse_at(&data[pos..], count, depth + 1)?;
                if sub.data_count != count {
                    return Err(PaxError::StructSubFrameDataCountMismatch {
                        expected: count,
                        actual: sub.data_count,
                    });
                }
                pos += used;
                fields.push((names[fields.len()].clone(), sub.decoded));
            }

            let rows: Vec<Option<StructValue>> = (0..count as usize)
                .map(|i| {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    if is_null { None } else { Some(StructValue { fields: fields.clone() }) }
                })
                .collect();
            Ok(DecodedColumn::Struct(rows))
        }
    }
}
