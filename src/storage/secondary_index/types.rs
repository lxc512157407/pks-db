/// 二级索引共享类型定义

/// 64 位记录指针，编码 region_id (高 16 位) + offset (低 48 位)
pub type RecordPtr = u64;
