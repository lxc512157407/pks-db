//! 错误类型——锚点⑥错误路径的载体（每类错误必须响亮报错）

use std::fmt;

/// PAX 格式解析错误
#[derive(Debug)]
pub enum PaxError {
    /// 锚点①: magic 不符
    InvalidMagic([u8; 4]),
    /// 锚点①: version 不支持（<4 或 >5）
    UnsupportedVersion(u32),
    /// 锚点②: 块 CRC 校验失败
    BlockCrcMismatch {
        block_offset: u64,
        expected: u32,
        actual: u32,
    },
    /// 锚点②: idx 配对校验失败
    SeqMismatch {
        pax_seq: u64,
        idx_seq: u64,
    },
    /// 锚点②: idx 头 CRC 失败
    IdxCrcMismatch { expected: u32, actual: u32 },
    /// 锚点③: VAR 段 zstd 扩展位（0x04，BATCH-13 存储层扩展）——本参考读侧
    /// 零第三方依赖纪律不引 zstd，声明式拒绝（storage 读侧自实现解压；
    /// 对拍契约 = 冻结格式核心，扩展位以本错误为界）
    VarZstdUnsupported,
    /// 锚点③: 未知/退役 enc_tag
    UnknownEncoding { enc_tag: u8, hint: &'static str },
    /// 锚点③: 非法 phys+enc 组合（附录 E 矩阵）
    InvalidPhysEncCombo { phys: u8, enc: u8 },
    /// 锚点③: frame_len 不一致
    FrameLenMismatch {
        declared: u32,
        actual: u32,
    },
    /// 锚点④: FSST sym_count 越界
    FsstSymCountExceeded { sym_count: u8 },
    /// 锚点④: FSST 符号长度越界（1-8）
    FsstSymLenInvalid { sym_len: u8 },
    /// 锚点④: VECTOR scalar_type 非法
    VectorScalarTypeInvalid { scalar_type: u8 },
    /// 锚点⑤: 删除合并 key→row 映射失败
    DeleteKeyToRowMappingFailed { key: i64 },
    /// 锚点⑦: 嵌套深度超限
    NestedDepthExceeded { depth: usize, max: usize },
    /// 锚点⑦: LIST offsets 长度不等于 data_count+1
    ListOffsetsLenMismatch { expected: usize, actual: usize },
    /// 锚点⑦: STRUCT 子列帧 data_count 不等
    StructSubFrameDataCountMismatch { expected: u32, actual: u32 },
    /// 锚点⑦: STRUCT field_count = 0
    StructFieldCountZero,
    /// 锚点⑦: 字段名重复
    DuplicateFieldName(String),
    /// 通用：文件截断
    UnexpectedEof { context: &'static str },
    /// 通用：UTF-8 解码失败（列名/字段名/FSST 符号）
    InvalidUtf8 { context: &'static str },
    /// 通用：varint 溢出
    VarintOverflow,
    /// 通用：reserved 字段非 0
    ReservedNotZero { field: &'static str, value: u64 },
    /// 通用：IO 错误包装
    ParseErrorIo(String),
    /// 通用：格式违例（演练发现的 spec 未写死边界，实现按最严解释响亮报错）
    FormatViolation(String),
}

impl fmt::Display for PaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PaxError::InvalidMagic(m) => write!(f,
                "invalid magic {:02x?}, expected b\"PAX1\" — file corrupted or not a PAX file", m),
            PaxError::VarZstdUnsupported => write!(f,
                "VAR segment zstd extension flag (0x04, storage-layer extension): not supported by this zero-dependency reference reader"),
            PaxError::UnsupportedVersion(v) => write!(f,
                "unsupported format version {} — versions <4 retired (use migration tool), >5 from a newer writer", v),
            PaxError::BlockCrcMismatch { block_offset, expected, actual } => write!(f,
                "block CRC mismatch at offset {}: stored 0x{:08x}, computed 0x{:08x} — block corrupted", block_offset, expected, actual),
            PaxError::SeqMismatch { pax_seq, idx_seq } => write!(f,
                "seq mismatch: .pax seq {} != .idx seq {} — files from different write generations, rebuild idx", pax_seq, idx_seq),
            PaxError::IdxCrcMismatch { expected, actual } => write!(f,
                "idx header CRC mismatch: stored 0x{:08x}, computed 0x{:08x}", expected, actual),
            PaxError::UnknownEncoding { enc_tag, hint } => write!(f,
                "unknown encoding tag {} — {}", enc_tag, hint),
            PaxError::InvalidPhysEncCombo { phys, enc } => write!(f,
                "invalid phys({})+enc({}) combo — see plan46 appendix E matrix", phys, enc),
            PaxError::FrameLenMismatch { declared, actual } => write!(f,
                "frame_len mismatch: declared {}, actual {} — frame layout broken", declared, actual),
            PaxError::FsstSymCountExceeded { sym_count } => write!(f,
                "FSST sym_count {} exceeds 254 (0x00 escape + 0xFF null sentinel occupy 2 slots)", sym_count),
            PaxError::FsstSymLenInvalid { sym_len } => write!(f,
                "FSST symbol length {} invalid, must be 1-8", sym_len),
            PaxError::VectorScalarTypeInvalid { scalar_type } => write!(f,
                "VECTOR scalar_type {} invalid, must be 0(f32)/1(f16)/2(f8)", scalar_type),
            PaxError::DeleteKeyToRowMappingFailed { key } => write!(f,
                "delete key {} not found in block keys — inconsistent delete set", key),
            PaxError::NestedDepthExceeded { depth, max } => write!(f,
                "nested depth {} exceeds limit {} — malicious file or format error", depth, max),
            PaxError::ListOffsetsLenMismatch { expected, actual } => write!(f,
                "LIST offsets count {} != data_count+1 ({})", actual, expected),
            PaxError::StructSubFrameDataCountMismatch { expected, actual } => write!(f,
                "STRUCT sub-frame data_count {} != parent {}", actual, expected),
            PaxError::StructFieldCountZero => write!(f,
                "STRUCT field_count=0 invalid — empty STRUCT expressed at SQL layer, not on disk"),
            PaxError::DuplicateFieldName(name) => write!(f,
                "duplicate STRUCT field name \"{}\"", name),
            PaxError::UnexpectedEof { context } => write!(f,
                "unexpected EOF: {}", context),
            PaxError::InvalidUtf8 { context } => write!(f,
                "invalid UTF-8: {}", context),
            PaxError::VarintOverflow => write!(f,
                "varint exceeds u32 range — malformed or hostile file"),
            PaxError::ReservedNotZero { field, value } => write!(f,
                "reserved field {} = {} (must be 0)", field, value),
            PaxError::ParseErrorIo(s) => write!(f, "io error: {}", s),
            PaxError::FormatViolation(s) => write!(f, "format violation: {}", s),
        }
    }
}

impl std::error::Error for PaxError {}

impl From<std::io::Error> for PaxError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::UnexpectedEof => PaxError::UnexpectedEof { context: "io" },
            _ => PaxError::ParseErrorIo(e.to_string()),
        }
    }
}

/// 便捷 Result 类型
pub type PaxResult<T> = Result<T, PaxError>;
