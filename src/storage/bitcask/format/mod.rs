/// 帧格式与记录编解码
///
/// 改进自 emdb format.rs：
/// - ns_id 从 u32 缩减到 u16（65535 命名空间足够）
/// - key_len 从 u32 缩减到 u16（64KB key 足够）
/// - 每条 Insert 记录节省 4 字节
/// - 加密记录预留 nonce+tag 空间

mod constants;
mod encode;
mod decode;
mod frame_reader;

#[cfg(test)]
mod tests_basic;

#[cfg(test)]
mod tests_frame;

#[cfg(test)]
mod tests_extended;

// ── 重导出所有公共类型 ──────────────────────────────────────────────────

pub use constants::{
    MAGIC,
    FRAME_HEADER_SIZE,
    FRAME_CRC_SIZE,
    FRAME_OVERHEAD,
    PAYLOAD_OFFSET,
    TAG_INSERT,
    TAG_REMOVE,
    TAG_NAMESPACE,
    TAG_VLOG_INSERT,
    TAG_ENCRYPTED_BIT,
    FORMAT_BINCODE,
    FORMAT_V2,
};

pub use encode::{
    encode_frame,
    encode_insert_payload,
    encode_remove_payload,
    encode_vlog_insert_payload,
    encode_namespace_payload,
};

pub use decode::{Record, decode_record};

pub use frame_reader::read_frame;
