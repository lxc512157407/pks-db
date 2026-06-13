/// 列存模块 - 负责列存表的创建、插入、扫描
///
/// 职责：
/// 1. 创建列存表（定义 Schema）
/// 2. 插入列存数据
/// 3. 列存扫描（按列查询）
/// 4. 列存聚合与过滤
///
/// 设计思想：
/// - 列存适合 OLAP 场景（大量数据聚合分析）
/// - PAX 格式：行组内列存储，兼顾 OLTP 和 OLAP

mod columnar_write;
mod columnar_read;

pub use columnar_write::*;
pub use columnar_read::*;
