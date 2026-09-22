//! 格式常量单源定义（plan46 §4.1 / §4.3 / 附录 B / 附录 C）
//! 
//! 本模块的常量必须与 plan46 spec 完全对齐，任何变更必须同时更新文档。

/// .pax 文件 magic
pub const MAGIC: &[u8; 4] = b"PAX1";

/// .idx 文件 magic
pub const IDX_MAGIC: &[u8; 4] = b"PXI1";

/// 版本号
pub const VERSION_V4: u32 = 4;
pub const VERSION_V5: u32 = 5;

/// 文件头长度
pub const HEADER_SIZE_V4: usize = 32;
pub const HEADER_SIZE_V5: usize = 40;

/// 列帧公共头长度
pub const COLUMN_FRAME_HEADER_SIZE: usize = 11;

/// idx v3 头长度
pub const IDX_HEADER_SIZE: usize = 28;

/// zone_map 长度
pub const ZONE_MAP_SIZE: usize = 41; // has_stats=1 时
pub const ZONE_MAP_MIN_SIZE: usize = 1; // has_stats=0 时

// ============================================================================
// enc_tag 空间（附录 B）
// ============================================================================

pub const ENC_V4_FIXED: u8 = 6;
pub const ENC_V4_VAR: u8 = 7;
pub const ENC_FORBP: u8 = 8;
pub const ENC_DICT: u8 = 9;
pub const ENC_FLOAT_XOR: u8 = 10;
pub const ENC_FSST: u8 = 11;
pub const ENC_VECTOR: u8 = 12;
pub const ENC_LIST: u8 = 13;
pub const ENC_STRUCT: u8 = 14;

/// 已退役的编码
pub const ENC_RETIRED_MIN: u8 = 0;
pub const ENC_RETIRED_MAX: u8 = 5;

// ============================================================================
// PHYS 类型空间（附录 C）
// ============================================================================

pub const PHYS_I64: u8 = 0;
pub const PHYS_F64: u8 = 1;
pub const PHYS_I32: u8 = 2;
pub const PHYS_U64: u8 = 3;
pub const PHYS_U32: u8 = 4;
pub const PHYS_DATE: u8 = 5;
pub const PHYS_TIME: u8 = 6;
pub const PHYS_TIMESTAMP: u8 = 7;
pub const PHYS_BOOL: u8 = 8;
pub const PHYS_DEC128: u8 = 9;
pub const PHYS_STR: u8 = 10;
pub const PHYS_BYTES: u8 = 11;
pub const PHYS_I4: u8 = 12;
pub const PHYS_I8: u8 = 13;
pub const PHYS_I16: u8 = 14;
pub const PHYS_U8: u8 = 15;
pub const PHYS_U16: u8 = 16;
pub const PHYS_F32: u8 = 17;
pub const PHYS_UUID: u8 = 18;
pub const PHYS_IPV4: u8 = 19;
pub const PHYS_IPV6: u8 = 20;
pub const PHYS_MAC: u8 = 21;
pub const PHYS_POINT: u8 = 22;
pub const PHYS_RECT: u8 = 23;
pub const PHYS_JSON: u8 = 24;
pub const PHYS_NESTED: u8 = 25;

// ============================================================================
// flags 位定义（列帧头）
// ============================================================================

pub const FLAG_HAS_VALIDITY: u8 = 0x01;
// VAR 数据段 zstd 压缩（BATCH-13 存储层扩展位）：写侧 storage 压，读侧 storage
// 解压。本参考读侧零第三方依赖纪律不引 zstd——读到该位返回 VarZstdUnsupported
// （声明式拒绝，非损坏误报）；冻结核心对拍不含此位。
pub const FLAG_VAR_ZSTD: u8 = 0x04;
pub const FLAG_HAS_IVF: u8 = 0x02;
pub const FLAG_HAS_REGION_CRC: u8 = 0x04;

// ============================================================================
// 索引模式
// ============================================================================

pub const STATS_MODE_NONE: u8 = 0;
pub const STATS_MODE_BLOOM: u8 = 3;

// ============================================================================
// 嵌套深度上限
// ============================================================================

pub const MAX_NESTED_DEPTH: usize = 32;
