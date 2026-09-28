//! 帧格式与记录编解码
//!
//! 改进自 emdb format.rs：
//! - ns_id 从 u32 缩减到 u16（65535 命名空间足够）
//! - key_len 从 u32 缩减到 u16（64KB key 足够）
//! - 每条 Insert 记录节省 4 字节
//! - 加密记录预留 nonce+tag 空间

mod constants;
mod decode;
mod encode;
#[cfg(test)]
mod decode_tests;
#[cfg(test)]
mod encode_posting_tests;
// 差距 #11：编解码字节快照回归（insta diff 审核替代手维护断言）
#[cfg(test)]
mod encode_snapshot_tests;
mod frame_reader;

// ── 重导出所有公共类型 ──────────────────────────────────────────────────

pub use constants::{
    FORMAT_BINCODE, FORMAT_V2, FRAME_CRC_SIZE, FRAME_HEADER_SIZE, FRAME_OVERHEAD, MAGIC,
    PAYLOAD_OFFSET, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_NAMESPACE, TAG_REMOVE, TAG_VLOG_INSERT,
};

pub use encode::{
    encode_frame, encode_insert_payload, encode_namespace_payload, encode_remove_payload,
    encode_vlog_insert_payload,
};

pub use decode::{Record, decode_record};

pub use frame_reader::read_frame;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "tests_extended.rs"]
mod tests_extended;
#[cfg(test)]
#[path = "tests_frame.rs"]
mod tests_frame;
