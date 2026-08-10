//! 二级索引共享类型定义

// AUDIT-2026-08-10 处置（⚪，设计限制）：region_id 占高 16 位，
// 最多支持 65535 个 region。未来扩展需改编码位数或 128 位指针。
/// 64 位记录指针，编码 region_id (高 16 位) + offset (低 48 位)
pub type RecordPtr = u64;
