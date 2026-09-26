//! WHERE 表达式与 RETURN 投影解析（自 cursor.rs 1:1 下沉）。

use std::collections::HashMap;

use crate::storage::graph_store::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};

use super::CypherParser;

impl<'a> CypherParser<'a> {

    /// 解析 WHERE 子句（递归下降：OR → AND → 比较/IN/LIKE）
    pub(crate) fn parse_where(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
        let expr = self.parse_or()?;
        pattern.where_clause = Some(expr);
        Ok(())
    }

    /// 解析 OR 层（最低优先级）
    pub(crate) fn parse_or(&mut self) -> Result<FilterExpr, String> {
        let mut left = self.parse_and()?;
        loop {
            self.skip_ws();
            if self.match_keyword("OR") {
                let right = self.parse_and()?;
                left = FilterExpr::Or(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// 解析 AND 层
    pub(crate) fn parse_and(&mut self) -> Result<FilterExpr, String> {
        let mut left = self.parse_comparison()?;
        loop {
            self.skip_ws();
            if self.match_keyword("AND") {
                let right = self.parse_comparison()?;
                left = FilterExpr::And(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    /// 解析比较/IN/LIKE 基本表达式
    pub(crate) fn parse_comparison(&mut self) -> Result<FilterExpr, String> {
        self.skip_ws();
        let var = self.parse_identifier();
        if var.is_empty() {
            return Err("WHERE expression missing the node variable name".to_string());
        }
        self.skip_ws();
        self.expect_char('.')?;
        let prop = self.parse_identifier();
        self.skip_ws();

        // IN 运算
        if self.match_keyword("IN") {
            self.skip_ws();
            self.expect_char('(')?;
            let mut values = Vec::new();
            loop {
                self.skip_ws();
                if self.peek() == Some(')') {
                    self.advance();
                    break;
                }
                let v = self.parse_value()?;
                values.push(v);
                self.skip_ws();
                if self.peek() == Some(',') {
                    self.advance();
                } else if self.peek() == Some(')') {
                    self.advance();
                    break;
                } else {
                    return Err("IN-list parse error, expected ',' or ')'".to_string());
                }
            }
            return Ok(FilterExpr::In { var, prop, values });
        }

        // LIKE 运算
        if self.match_keyword("LIKE") {
            self.skip_ws();
            // LIKE 后面必须是一个字符串字面量
            let pattern_val = self.parse_string_value()?;
            match pattern_val {
                PropValue::Str(s) => {
                    return Ok(FilterExpr::Like {
                        var,
                        prop,
                        pattern: s,
                    });
                }
                _ => return Err("LIKE pattern must be a string".to_string()),
            }
        }

        // 比较运算符：= != >= <= > <
        let op = match self.peek() {
            Some('=') => {
                self.advance();
                CompareOp::Eq
            }
            Some('!') => {
                self.advance();
                self.expect_char('=')?;
                CompareOp::Ne
            }
            Some('>') => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    CompareOp::Ge
                } else {
                    CompareOp::Gt
                }
            }
            Some('<') => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    CompareOp::Le
                } else {
                    CompareOp::Lt
                }
            }
            _ => {
                return Err(format!(
                    "WHERE unsupported operator (supported: = != > < >= <= IN LIKE): found '{}'",
                    self.peek().unwrap_or(' ')
                ));
            }
        };

        self.skip_ws();
        let value = self.parse_value()?;
        Ok(FilterExpr::Compare {
            var,
            prop,
            op,
            value,
        })
    }

    /// 解析 RETURN 子句
    pub(crate) fn parse_return(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
        loop {
            self.skip_ws();
            let field = self.parse_identifier();

            // 检查是否有 .prop
            self.skip_ws();
            if self.peek() == Some('.') {
                self.advance();
                let prop = self.parse_identifier();
                pattern.returns.push(format!("{}.{}", field, prop));
            } else if !field.is_empty() {
                pattern.returns.push(field);
            }

            self.skip_ws();
            if self.peek() == Some(',') {
                self.advance();
            } else {
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn expect_char(&mut self, expected: char) -> Result<(), String> {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.advance();
            Ok(())
        } else {
            Err(format!(
                "expected '{}', found '{}'",
                expected,
                self.peek().unwrap_or(' ')
            ))
        }
    }
}
