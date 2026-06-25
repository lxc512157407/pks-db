//! 帧格式常量与标记定义
//!
//! 帧布局：
//!   [magic:4][payload_len:4][payload:N][crc32:4]
//!   总开销 = 12 字节/帧
//!
//! Payload 布局（按 tag）：
//!   Insert:    [tag:1][ns_id:2][key_len:2][key][value_len:4][value][expires_at:8]
//!   Remove:    [tag:1][ns_id:2][key_len:2][key]
//!   Namespace: [tag:1][ns_id:2][name_len:2][name]

// ── 帧常量 ──────────────────────────────────────────────────────────────

/// 魔数 "PKS\x01"，区分 emdb 的 0x46535901
pub const MAGIC: u32 = 0x504B5301;

/// 帧头大小 = magic(4) + payload_len(4)
pub const FRAME_HEADER_SIZE: usize = 8;

/// 帧尾大小 = crc32(4)
pub const FRAME_CRC_SIZE: usize = 4;

/// 每帧固定开销
pub const FRAME_OVERHEAD: usize = FRAME_HEADER_SIZE + FRAME_CRC_SIZE; // 12

/// payload 起始偏移（帧头之后）
pub const PAYLOAD_OFFSET: u64 = FRAME_HEADER_SIZE as u64;

// ── Tag 常量 ────────────────────────────────────────────────────────────

pub const TAG_INSERT: u8 = 0x00;
pub const TAG_REMOVE: u8 = 0x01;
pub const TAG_NAMESPACE: u8 = 0x02;
/// Insert with vLog ref：value 被分离到 vLog segment
pub const TAG_VLOG_INSERT: u8 = 0x03;
/// bit 7 = 加密标志
pub const TAG_ENCRYPTED_BIT: u8 = 0x80;

/// Value 格式标记：自描述行格式（存于 value 第 1 字节）
///
/// 历史命名：源自早期 bincode crate 序列化。当前写入路径已切换为自研紧凑编码
///（`encode_self_describing_payload`：u32 num_fields + u16 name_len + CompactValue），
/// 不再依赖 bincode crate。常量名保留以避免破坏磁盘格式标识的稳定性。
pub const FORMAT_BINCODE: u8 = 0x01;
/// Value 格式标记：V2 紧凑格式（无字段名 + bitmap，存于 value 第 1 字节）
pub const FORMAT_V2: u8 = 0x02;
