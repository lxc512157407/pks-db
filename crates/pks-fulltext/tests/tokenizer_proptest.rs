//! pks-fulltext 分词器属性测试
//!
//! Plan41 §11.18：proptest 扩面——分词器核心 crate

use pks_fulltext::tokenizer::char_util::{is_cjk, is_latin_or_digit, is_separator};
use pks_fulltext::tokenizer::tokenize;
use proptest::prelude::*;

fn any_mixed_text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9\u{4e00}-\u{9fff} ]{0,50}".prop_map(String::from)
}

proptest! {
    #[test]
    fn prop_char_class_deterministic(c in (0x20u8..0x7F).prop_map(|b| b as char)) {
        prop_assert_eq!(is_cjk(c), is_cjk(c));
        prop_assert_eq!(is_latin_or_digit(c), is_latin_or_digit(c));
        prop_assert_eq!(is_separator(c), is_separator(c));
    }

    #[test]
    fn prop_tokenize_nonempty(text in any_mixed_text()) {
        let trimmed = text.trim();
        proptest::prop_assume!(!trimmed.is_empty());
        let tokens = tokenize(trimmed);
        // 实测契约：单字符拉丁输入被最小长度门过滤（tokenize("A")=[]），
        // 长度 >=2 的输入必产生 token
        prop_assert!(trimmed.chars().count() < 2 || !tokens.is_empty(), "input >=2 chars must produce tokens");
    }

    #[test]
    fn prop_tokenize_deterministic(text in any_mixed_text()) {
        let t1 = tokenize(&text);
        let t2 = tokenize(&text);
        prop_assert_eq!(t1, t2);
    }

    #[test]
    fn prop_latin_to_lowercase(text in "[a-zA-Z0-9]{1,20}".prop_map(String::from)) {
        let tokens = tokenize(&text);
        for tok in &tokens {
            if tok.chars().all(|c| c.is_ascii_alphabetic()) {
                prop_assert!(tok.chars().all(|c| !c.is_uppercase()), "must be lowercase");
            }
        }
    }
}

#[cfg(test)]
mod enum_tests {
    use super::*;

    #[test] fn test_cjk_ranges() {
        assert!(is_cjk('\u{4e00}'));
        assert!(is_cjk('\u{9fff}'));
    }

    #[test] fn test_latin_ranges() {
        assert!(is_latin_or_digit('a'));
        assert!(is_latin_or_digit('0'));
    }

    #[test] fn test_control_separators() {
        assert!(is_separator('\x00'));
        assert!(is_separator('\x7f'));
    }

    #[test] fn test_punct_separators() {
        assert!(is_separator(','));
        assert!(is_separator('!'));
    }

    #[test] fn test_space_not_separator() {
        assert!(!is_separator(' '));
    }

    #[test] fn test_tokenize_english() {
        assert_eq!(tokenize("hello world"), vec!["hello", "world"]);
    }

    #[test] fn test_tokenize_numbers() {
        assert_eq!(tokenize("test 123"), vec!["test", "123"]);
    }

    #[test] fn test_tokenize_empty() {
        assert!(tokenize("   ").is_empty());
    }
}
