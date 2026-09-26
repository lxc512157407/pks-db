use super::*;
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

