use crate::storage::graph_store::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};
use std::collections::HashMap;

pub(super) struct CypherParser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> CypherParser<'a> {
    pub(super) fn new(input: &'a str) -> Self {
        CypherParser { input, pos: 0 }
    }

    fn remaining(&self) -> &'a str {
        &self.input[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.remaining().chars().next()
    }

    fn advance(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
    }

    /// 跳过空白并匹配关键字（大小写不敏感）
    fn match_keyword(&mut self, keyword: &str) -> bool {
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

    fn expect_keyword(&mut self, keyword: &str) -> Result<(), String> {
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

    pub(super) fn parse(&mut self) -> Result<GraphPattern, String> {
        let mut pattern = GraphPattern::new();

        // MATCH
        self.expect_keyword("MATCH")?;

        // 解析模式链：(node)-[edge]-(node)-[edge]-...
        self.parse_pattern_chain(&mut pattern)?;

        // 可选 WHERE
        if self.match_keyword("WHERE") {
            self.parse_where(&mut pattern)?;
        }

        // 可选 RETURN
        if self.match_keyword("RETURN") {
            self.parse_return(&mut pattern)?;
        }

        Ok(pattern)
    }

    /// 解析模式链: (a)-[:R]->(b)-[:R2]->(c)
    fn parse_pattern_chain(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
        // 第一个节点
        let first_node = self.parse_node()?;
        let first_var = first_node.var.clone();
        pattern.nodes.push(first_node);

        let mut current_var = first_var;

        // 循环: -(edge)-(node)
        loop {
            self.skip_ws();

            // 检查是否是边（以 - 或 < 开头）
            match self.peek() {
                Some('-') | Some('<') => {
                    let (edge, next_var) = self.parse_edge_and_node(&current_var, pattern)?;
                    pattern.edges.push(edge);
                    current_var = next_var;
                }
                _ => break,
            }
        }

        Ok(())
    }

    /// 解析节点: (var:Label {prop:value})
    fn parse_node(&mut self) -> Result<NodePattern, String> {
        self.skip_ws();
        self.expect_char('(')?;

        let mut node = NodePattern::new("_");

        self.skip_ws();

        // 变量名
        if let Some(ch) = self.peek()
            && (ch.is_alphabetic() || ch == '_')
        {
            let name = self.parse_identifier();
            node.var = name;
        }

        self.skip_ws();

        // 标签 (:Label)
        if self.peek() == Some(':') {
            self.advance();
            let label = self.parse_identifier();
            node.label = Some(label);
        }

        self.skip_ws();

        // 属性 {name:'value'}
        if self.peek() == Some('{') {
            let props = self.parse_props()?;
            node.props = props;
        }

        self.skip_ws();
        self.expect_char(')')?;

        Ok(node)
    }

    /// 解析边和下一个节点: -[:LABEL]->(b) 或 <-[:LABEL]- (b) 或 -[:LABEL]- (b)
    fn parse_edge_and_node(
        &mut self,
        from_var: &str,
        pattern: &mut GraphPattern,
    ) -> Result<(EdgePattern, String), String> {
        let mut left_arrow = false;
        let mut right_arrow = false;

        self.skip_ws();

        // 左箭头 <
        if self.peek() == Some('<') {
            self.advance();
            left_arrow = true;
        }

        // -
        self.expect_char('-')?;

        self.skip_ws();

        // 边定义 [:LABEL] 或 [:LABEL*1..3]
        let mut edge_label: Option<String> = None;
        let mut var: Option<String> = None;
        let mut min_hops = 1;
        let mut max_hops = 1;

        if self.peek() == Some('[') {
            self.advance(); // [
            self.skip_ws();

            // 可选变量名
            if let Some(ch) = self.peek() {
                if ch.is_alphabetic() || ch == '_' {
                    let ident = self.parse_identifier();
                    self.skip_ws();
                    if self.peek() == Some(':') {
                        var = Some(ident);
                        self.advance();
                        edge_label = Some(self.parse_identifier());
                    } else {
                        // 无标签的变量名
                        var = Some(ident);
                    }
                } else if ch == ':' {
                    self.advance();
                    edge_label = Some(self.parse_identifier());
                }
            }

            self.skip_ws();

            // 变长 *min..max
            if self.peek() == Some('*') {
                self.advance();
                let (lo, hi) = self.parse_range()?;
                min_hops = lo;
                max_hops = hi;
            }

            self.skip_ws();
            self.expect_char(']')?;
        }

        self.skip_ws();

        // -
        self.expect_char('-')?;

        // 右箭头 >
        if self.peek() == Some('>') {
            self.advance();
            right_arrow = true;
        }

        let direction = EdgeDir::from_arrow(left_arrow, right_arrow);

        // 下一个节点
        let next_node = self.parse_node()?;
        let next_var = next_node.var.clone();

        // 如果节点变量不存在于 nodes 中，则添加
        if !pattern.nodes.iter().any(|n| n.var == next_var) {
            pattern.nodes.push(next_node);
        }

        let edge = EdgePattern {
            var,
            from: from_var.to_string(),
            to: next_var.clone(),
            label: edge_label,
            direction,
            min_hops,
            max_hops,
        };

        Ok((edge, next_var))
    }

    /// 解析变长范围 *1..3 或 *..3 或 *2.. 或裸 *
    fn parse_range(&mut self) -> Result<(usize, usize), String> {
        // 读取到 ] 或 ,
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch == ']' || ch.is_whitespace() {
                break;
            }
            self.advance();
        }
        let range_str = &self.input[start..self.pos];

        // BATCH4-🔴-6 修复：裸 `*`（空 range_str）= 变长跳数 1..6（默认上限）。
        if range_str.is_empty() {
            return Ok((1, 6));
        }

        if let Some(dot_pos) = range_str.find("..") {
            let lo_str = &range_str[..dot_pos];
            let hi_str = &range_str[dot_pos + 2..];

            let lo: usize = if lo_str.is_empty() {
                1
            } else {
                lo_str
                    .parse()
                    .map_err(|_| format!("invalid range lower bound: {}", lo_str))?
            };
            let hi: usize = if hi_str.is_empty() {
                lo + 5 // 默认 5 跳上限
            } else {
                hi_str
                    .parse()
                    .map_err(|_| format!("invalid range upper bound: {}", hi_str))?
            };
            Ok((lo, hi))
        } else {
            // 固定值 *3 = 正好 3 跳
            let n: usize = range_str
                .parse()
                .map_err(|_| format!("invalid range: {}", range_str))?;
            Ok((n, n))
        }
    }

    /// 解析属性 {key:value, key2:value2}
    fn parse_props(&mut self) -> Result<HashMap<String, PropValue>, String> {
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
    fn parse_value(&mut self) -> Result<PropValue, String> {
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
    fn parse_string_value(&mut self) -> Result<PropValue, String> {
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
    fn parse_number_value(&mut self) -> Result<PropValue, String> {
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
    fn consume_number_tail(&mut self) -> bool {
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
    fn parse_identifier(&mut self) -> String {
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

    /// 解析 WHERE 子句（递归下降：OR → AND → 比较/IN/LIKE）
    fn parse_where(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
        let expr = self.parse_or()?;
        pattern.where_clause = Some(expr);
        Ok(())
    }

    /// 解析 OR 层（最低优先级）
    fn parse_or(&mut self) -> Result<FilterExpr, String> {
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
    fn parse_and(&mut self) -> Result<FilterExpr, String> {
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
    fn parse_comparison(&mut self) -> Result<FilterExpr, String> {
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
    fn parse_return(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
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

    fn expect_char(&mut self, expected: char) -> Result<(), String> {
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
