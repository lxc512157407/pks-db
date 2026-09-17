//! 自适应中英文混合分词器
//!
//! 策略：
//! - 英文/数字：按空白符和标点拆分，转小写
//! - 中文：Aho-Corasick 自动机最长匹配 + 单字回退
//! - 全角字母（A1-FE 区）：同 CJK 路径处理，小写归一（2026-09-17 方案 A）
//! - 共现统计：Church & Hanks 1990，自动发现高频二元组并提升为词典词
//! - 全局状态：LazyLock<AdaptiveTokenizer> 跨调用持久化
//!
//! # 兼容性提示
//! 2026-09-17 方案 A：CJK 分支统一小写归一，与 latin 分支行为对齐。
//! 若存量全文索引里有全角大写 token（如 'ＡＢＣ'），升级后查询需 REINDEX
//! 才能匹配（查询词 'abc' 会被小写归一，与索引中未归一的 token 不匹配）。
//!
//! H101 真正修复：使用读写锁分离
//! - tokenize() 使用 read() 锁，支持并发分词
//! - feed_text() 使用 write() 锁更新共现统计

mod adaptive;
mod aho_corasick;
pub mod char_util; // 公开以支持集成测试（铁律 17 §4）
mod cooccurrence;
// 2026-09-17：tests.rs 此前无 mod 声明从未被编译——死测试文件复活
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

pub use adaptive::AdaptiveTokenizer;

// 铁律 17 §4：为集成测试暴露内部函数（#[doc(hidden)] pub）
#[doc(hidden)]
pub use char_util::{
    is_cjk as _char_util_is_cjk, is_latin_or_digit as _char_util_is_latin_or_digit,
    is_separator as _char_util_is_separator,
};

/// 全局自适应分词器，LazyLock 持久化跨调用
///
// STATIC_OK: 无状态tokenizer，初始化后只读
pub static ADAPTIVE_TOKENIZER: LazyLock<AdaptiveTokenizer> = LazyLock::new(AdaptiveTokenizer::new);

/// 主分词函数：中英文混合感知（使用全局自适应分词器）
///
/// H101 真正修复：tokenize() 使用 read() 锁，支持并发分词
pub fn tokenize(text: &str) -> Vec<String> {
    ADAPTIVE_TOKENIZER.tokenize(text)
}

/// 供 BM25 insert_doc 调用：更新共现统计
pub fn feed_text_to_tokenizer(text: &str) {
    ADAPTIVE_TOKENIZER.feed_text(text);
}
