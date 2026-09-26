//! v1.6 S4：Arrow IPC 载荷编码工具（feature = "payload_formats"）
//!
//! 将 `Vec<HashMap<String, Value>>` 编码为 Arrow IPC stream 的 base64。
//! 返回 None 表示数据为空（语义 = 空结果集，不触发编码）。

/// plan51 A' 出口字节门：编码产物 base64 长度上限，与入口侧
/// `pks-protocol validate.rs` 的 `MAX_DATA_ARROW_B64_LEN`（64MB×1.37）
/// 同值对称——两门之间 wire 契约一致，任一侧超限都不产生"半合法"载荷。
/// 超限时出口回退 JSON（`data_arrow` 缺省），入口直接拒绝。
/// 字面量须带 u64 后缀：裸整数字面量按 i32 推断，64MiB×137 在 const 求值期溢出（E0080）。
pub const MAX_DATA_ARROW_B64_LEN: usize = (64u64 * 1024 * 1024 * 137 / 100) as usize;

/// plan51 §5.3 小结果下限：行数低于此值时 arrow 出口回退 JSON
///（IPC schema/帧头/base64 固定成本在小结果占比过高，可能比查询还贵）。
/// 初值 32 为保守结构阈值，release 基准后按直通 vs JSON 交叉点校准
///（见 dispatch_post 编码点注释）。
pub const MIN_ARROW_ROWS: usize = 32;

/// plan51 A' 出口字节门包装：编码后检查 base64 长度，超限返回 None
/// （调用方回退 JSON 路径——`data_arrow` 缺省、`data` 保持原行）。
/// 阈值参数化是**为可测性**：单测用小阈值验证门行为，生产调用点传
/// [`MAX_DATA_ARROW_B64_LEN`]。

#[cfg(feature = "payload_formats")]
mod arrow_decode;
#[cfg(feature = "payload_formats")]
mod arrow_encode;
#[cfg(feature = "payload_formats")]
mod arrow_passthrough;

#[cfg(feature = "payload_formats")]
pub use arrow_decode::decode_data_arrow;
#[cfg(feature = "payload_formats")]
pub use arrow_encode::{encode_data_arrow, encode_data_arrow_bounded};
#[cfg(feature = "payload_formats")]
pub use arrow_passthrough::{arrow_passthrough_type, chunks_to_arrow_b64};
