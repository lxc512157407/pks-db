//! 字面量与标识符解析（自 cursor.rs 1:1 下沉）：props / 值 / 字符串 / 数值。

use std::collections::HashMap;

use crate::storage::graph_store::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};

use super::CypherParser;

impl<'a> CypherParser<'a> {

    /// 解析属性 {key:value, key2:value2}
    pub(crate) fn parse_props(&mut self) -> Result<HashMap<String, PropValue>, String> {
        let mut props = HashMap::new();
        self.expect_char('{')?;

        loop {
            self.skip_ws();
            if self.peek() == Some('}') {
                self.advance();
                break;
            }

            let key = self.parse_identifier();
            self.skip_ws();
            self.expect_char(':')?;
            self.skip_ws();
            let value = self.parse_value()?;
            props.insert(key, value);

            self.skip_ws();
            if self.peek() == Some(',') {
                self.advance();
            } else if self.peek() == Some('}') {
                self.advance();
                break;
            } else {
                return Err("property parse error, expected ',' or '}'".to_string());
            }
        }

        Ok(props)
    }

    /// 解析值: 'string' 或 数字 或 true/false
    pub(crate) fn parse_value(&mut self) -> Result<PropValue, String> {
        self.skip_ws();

        match self.peek() {
            Some('\'') | Some('"') => self.parse_string_value(),
            Some(ch) if ch.is_ascii_digit() || ch == '-' => self.parse_number_value(),
            _ => {
                // 可能是 true/false
                if self.match_keyword("true") {
                    Ok(PropValue::Bool(true))
                } else if self.match_keyword("false") {
                    Ok(PropValue::Bool(false))
                } else {
                    Err(format!(
                        "cannot parse value: '{}'",
                        self.remaining().chars().take(10).collect::<String>()
                    ))
                }
            }
        }
    }

    /// 解析带引号的字符串字面量（已由调用方 peek 确认首字符为引号）。
    pub(crate) fn parse_string_value(&mut self) -> Result<PropValue, String> {
        let quote = self.advance().unwrap();
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch == quote {
                let s = self.input[start..self.pos].to_string();
                self.advance();
                return Ok(PropValue::Str(s));
            }
            self.advance();
        }
        Err("unterminated string".to_string())
    }

    /// 解析数字字面量（整数或浮点）。调用方已确认首字符为数字或 '-'。
    pub(crate) fn parse_number_value(&mut self) -> Result<PropValue, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.advance();
        }
        let has_dot = self.consume_number_tail();
        let num_str = &self.input[start..self.pos];
        if has_dot {
            let f: f64 = num_str
                .parse()
                .map_err(|_| format!("invalid float: {}", num_str))?;
            Ok(PropValue::Float(f))
        } else {
            let i: i64 = num_str
                .parse()
                .map_err(|_| format!("invalid integer: {}", num_str))?;
            Ok(PropValue::Int(i))
        }
    }

    /// 消费数字尾部的整数位与至多一个小数点，返回是否含小数点。
    pub(crate) fn consume_number_tail(&mut self) -> bool {
        let mut has_dot = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.advance();
            } else if c == '.' && !has_dot {
                has_dot = true;
                self.advance();
            } else {
                break;
            }
        }
        has_dot
    }

    /// 解析标识符（字母/数字/下划线）
    pub(crate) fn parse_identifier(&mut self) -> String {
        self.skip_ws();
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' {
                self.advance();
            } else {
                break;
            }
        }
        self.input[start..self.pos].to_string()
    }
}
