//! 自适应分词器 — Plan34 S2-4 后的根包侧布局
//!
//! tokenizer 域（adaptive/aho_corasick/char_util/cooccurrence）已整体迁
//! crates/pks-fulltext；本模块为其薄 re-export 门面，保持全库
//! `crate::storage::tokenizer::` 引用零改动（char_util 因铁律 17 §4
//! 集成测试公开，re-export 同步公开）。

pub use pks_fulltext::tokenizer::*;
pub use pks_fulltext::tokenizer::char_util;
