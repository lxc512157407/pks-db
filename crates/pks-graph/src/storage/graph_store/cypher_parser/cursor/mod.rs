//! Cypher 解析器游标（cursor.rs 目录化 1:1 下沉）：token 流基础操作 + parse 主入口。

use crate::storage::graph_store::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};
use std::collections::HashMap;

pub(crate) struct CypherParser<'a> {
    pub(crate) input: &'a str,
    pub(crate) pos: usize,
}

impl<'a> CypherParser<'a> {
    pub(crate) fn new(input: &'a str) -> Self {
        CypherParser { input, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> &'a str {
        &self.input[self.pos..]
    }

    pub(crate) fn peek(&self) -> Option<char> {
        self.remaining().chars().next()
    }

    pub(crate) fn advance(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    pub(crate) fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
    }

    /// 跳过空白并匹配关键字（大小写不敏感）
    pub(crate) fn match_keyword(&mut self, keyword: &str) -> bool {
        self.skip_ws();
        let remaining = self.remaining();
        if remaining.len() >= keyword.len() {
            let prefix = &remaining[..keyword.len()];
            if prefix.eq_ignore_ascii_case(keyword) {
                // 确保后面不是字母（词边界）
                let after = &remaining[keyword.len()..];
                if after.is_empty() || !after.chars().next().unwrap().is_alphanumeric() {
                    self.pos += keyword.len();
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn expect_keyword(&mut self, keyword: &str) -> Result<(), String> {
        if self.match_keyword(keyword) {
            Ok(())
        } else {
            Err(format!(
                "expected keyword '{}', found '{}'",
                keyword,
                &self.remaining()[..self.remaining().chars().take(20).collect::<String>().len()]
            ))
        }
    }

}

mod expr;
mod pattern;
mod value;

