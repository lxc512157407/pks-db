/// BM25 倒排索引模块
///
/// 核心架构：TextPostingIndex 全文倒排索引 + BM25 评分引擎。
/// 支持三种 BM25 变体：Classic、BM25L、BM25+。
/// 模块拆分为：
/// - `types`: 内部数据结构和参数定义
/// - `index_ops`: 文档插入/删除操作
/// - `search`: BM25 搜索和评分
mod types;
mod index_ops;
mod search;

pub use types::{Bm25Variant, Bm25Params};
pub use search::TextPostingIndex;
