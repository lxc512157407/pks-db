use super::*;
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
    pub(crate) fn parse_at(data: &[u8], expected_rows: u32, depth: usize) -> PaxResult<(Self, usize)> {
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

}
