//! 自适应中英文混合分词器
//!
//! 策略：
//! - 英文/数字：按空白符和标点拆分，转小写
//! - 中文：Aho-Corasick 自动机最长匹配 + 单字回退
//! - 共现统计：Church & Hanks 1990，自动发现高频二元组并提升为词典词
//! - 全局状态：Lazy<RwLock<AdaptiveTokenizer>> 跨调用持久化

mod adaptive;
mod aho_corasick;
mod char_util;
mod cooccurrence;

use std::sync::{LazyLock, RwLock};

pub use adaptive::AdaptiveTokenizer;

/// 全局自适应分词器，Lazy<RwLock> 持久化跨调用
pub static ADAPTIVE_TOKENIZER: LazyLock<RwLock<AdaptiveTokenizer>> =
    LazyLock::new(|| RwLock::new(AdaptiveTokenizer::new()));

/// 主分词函数：中英文混合感知（使用全局自适应分词器）
///
/// H101 修复：unwrap_or_else 处理锁中毒，避免 panic。
/// tokenize 需要 &mut self 更新共现统计，无法改为 read()。
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokenizer = ADAPTIVE_TOKENIZER
        .write()
        .unwrap_or_else(|e| e.into_inner());
    tokenizer.tokenize(text)
}

/// 供 BM25 insert_doc 调用：更新共现统计
pub fn feed_text_to_tokenizer(text: &str) {
    let mut tokenizer = ADAPTIVE_TOKENIZER
        .write()
        .unwrap_or_else(|e| e.into_inner());
    tokenizer.feed_text(text);
}
