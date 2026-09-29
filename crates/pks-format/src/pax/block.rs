use super::*;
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

        // 块有效区间 = [0, block_end)，其中 block_end = 4(CRC) + block_len。
        // 必须先于 CRC 切片校验，否则畸形 block_len 会让 data[4..4+block_len] 越界 panic。
        let block_end = 4 + block_len as usize;
        if block_end > data.len() {
            return Err(PaxError::UnexpectedEof { context: "block body (block_len exceeds data)" });
        }

        // CRC 覆盖范围：从 block_len 字段到块尾（不含 CRC 自身 4B）
        let computed = crate::Crc32::new().checksum(&data[4..block_end]);
        if computed != crc_stored {
            return Err(PaxError::BlockCrcMismatch { block_offset: file_offset, expected: crc_stored, actual: computed });
        }

        let mut pos = 12usize;
        // keys: i64 × row_count——必须落在块有效区间内
        // （block_len 太小声明不下这么多 key 属畸形，返回 Err 而非越界 panic）
        let mut keys = Vec::with_capacity(row_count as usize);
        for _ in 0..row_count {
            if pos + 8 > block_end {
                return Err(PaxError::UnexpectedEof { context: "block keys exceed block_len" });
            }
            let key = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
            keys.push(key);
            pos += 8;
        }
        // deleted 位图：⌈row_count/8⌉ 字节，且必须落在块有效区间内
        let del_len = (row_count as usize + 7) / 8;
        if pos + del_len > block_end {
            return Err(PaxError::UnexpectedEof { context: "deleted bitmap exceeds block_len" });
        }
        let deleted = data[pos..pos + del_len].to_vec();
        pos += del_len;

        // 列帧区域：截止到块尾（不能划到切片尾，否则多块文件会把后续块字节并进本块）
        // 此时 pos ≤ block_end 已由上面两道检查保证，切片恒合法。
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

