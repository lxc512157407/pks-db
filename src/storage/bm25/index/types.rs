//! 实现成熟度: [Full]
//!
/// BM25 内部数据结构和参数定义
use std::collections::HashMap;

/// 单条 Posting：记录某个 term 在某文档中的词频
#[derive(Debug, Clone)]
pub(crate) struct Posting {
    pub(crate) doc_id: u64,
    pub(crate) tf: u32,
}

/// 文档统计
#[derive(Debug, Clone)]
pub(crate) struct DocStats {
    /// token 数量
    pub(crate) len: u32,
    #[allow(dead_code)]
    pub(crate) doc_id: u64,
}

/// BM25 变体
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bm25Variant {
    /// 经典 Okapi BM25
    Classic,
    /// BM25L：先长度归一化 tf，再饱和
    BM25L,
    /// BM25+：低频匹配 boost
    BM25Plus,
}

/// BM25 参数
#[derive(Debug, Clone)]
pub struct Bm25Params {
    /// 词频饱和度 (1.2 ~ 2.0)
    pub k1: f32,
    /// 文档长度归一化 (0.75)
    pub b: f32,
    /// BM25+ 的 delta 参数
    pub delta: f32,
    /// 使用的 BM25 变体
    pub variant: Bm25Variant,
}

impl Default for Bm25Params {
    fn default() -> Self {
        Self {
            k1: 1.5,
            b: 0.75,
            delta: 1.0,
            variant: Bm25Variant::Classic,
        }
    }
}

/// 全文倒排索引核心数据
pub(crate) struct IndexData {
    /// term → Posting 列表（按 doc_id 排序）
    pub(crate) postings: HashMap<String, Vec<Posting>>,
    /// 文档 ID → 文档统计
    pub(crate) docs: HashMap<u64, DocStats>,
    /// 总文档数
    pub(crate) total_docs: u64,
    /// 所有文档 token 总长度
    pub(crate) total_doc_len: u64,
    /// 平均文档长度
    pub(crate) avg_doc_len: f64,
    /// BM25 参数
    pub(crate) params: Bm25Params,
    /// 查询历史
    pub(crate) query_history: std::sync::Mutex<Vec<String>>,
    /// 字段权重（BM25F）
    pub(crate) field_weights: HashMap<String, f32>,
}
