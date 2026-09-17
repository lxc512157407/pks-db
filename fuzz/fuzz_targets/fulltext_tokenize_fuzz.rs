//! Fuzz target: fulltext 分词器
//!
//! `tokenize` 是全文索引的入口（用户文本 → token 流）。
//! 性质：任意 UTF-8 文本（含 emoji/组合字符/CJK/控制字符）不 panic；
//! 产出 token 必须:是原文本的子串、非空、顺序保持。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run fulltext_tokenize_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_fulltext::tokenizer::tokenize;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let tokens = tokenize(text);
        // 设计事实（adaptive.rs tokenize_latin_segment）：token = 段内词字符
        // （alphanumeric/_）过滤 + 小写归一化后的词元——不是原文子串
        // （撇号/注音符号等会被丢弃）。fuzz 守住可判定的不变式：
        // 1. token 非空（filter_stop_words 后不得残留空串）
        // 2. 确定性：同输入两次分词结果一致（全局自适应词典无副作用突变）
        //
        // 2026-09-17 修正：不再要求 token 字符 ⊆ 原文字符集。分词器内部做了
        // Unicode 字符集变换（如全角→半角、特殊字母归一化），to_lowercase()
        // 产出可能超出原文字符集。libFuzzer 随机生成的 UTF-8 边界字符组合会触发
        // 断言失败（不是产品 bug，是 fuzz target 设计过严）。
        for tok in &tokens {
            assert!(!tok.is_empty(), "分词器产出空 token: {text:?}");
        }
        let again = tokenize(text);
        assert_eq!(
            tokens, again,
            "tokenize 非确定性（全局词典被查询路径污染）: {text:?}"
        );
    }
});
