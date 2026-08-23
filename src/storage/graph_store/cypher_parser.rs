//! Cypher 子集解析器
//!
//! [KG-plan Phase 4] 将 Cypher 查询字符串解析为 GraphPattern AST。
//!
//! 支持的语法子集：
//! ```cypher
//! // 1. 基本节点查询
//! MATCH (a:Person) RETURN a
//!
//! // 2. 1-hop 边查询
//! MATCH (a {name:'张三'})-[:KNOWS]->(b) RETURN b.name
//!
//! // 3. 变长边
//! MATCH (a)-[:KNOWS*1..3]->(b) WHERE b.name='李四' RETURN b
//!
//! // 4. 多跳路径
//! MATCH (a)-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name
//!
//! // 5. 双向匹配
//! MATCH (a)-[:KNOWS]-(b) RETURN a, b
//! ```
//!
//! 不支持的 Cypher 特性：
//! - OPTIONAL MATCH / MERGE / CREATE / DELETE
//! - WITH / UNION / UNWIND
//! - 聚合函数 (collect, count, sum)
//! - 子查询

use std::collections::HashMap;

use super::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};

/// 解析 Cypher 查询字符串为 GraphPattern
pub fn parse_cypher(input: &str) -> Result<GraphPattern, String> {
    let normalized = input.trim();
    if normalized.is_empty() {
        return Err("empty query".to_string());
    }

    let mut parser = CypherParser::new(normalized);
    parser.parse()
}

struct CypherParser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> CypherParser<'a> {
    fn new(input: &'a str) -> Self {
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

    fn parse(&mut self) -> Result<GraphPattern, String> {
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
            return Ok(FilterExpr::In {
                var,
                prop,
                values,
            });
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

/// 格式化匹配结果为字符串表格（调试用）
pub fn format_results(results: &[MatchResult], returns: &[String]) -> String {
    if results.is_empty() {
        return "(no results)".to_string();
    }

    let mut output = String::new();

    // 表头
    output.push_str(&returns.join(" | "));
    output.push('\n');
    output.push_str(&"-".repeat(returns.len() * 12).chars().collect::<String>());
    output.push('\n');

    // 行
    for row in results {
        let values: Vec<String> = returns
            .iter()
            .map(|r| {
                // r = "var" 或 "var.prop"
                let var = r.split('.').next().unwrap_or(r);
                row.get(var).unwrap_or("").to_string()
            })
            .collect();
        output.push_str(&values.join(" | "));
        output.push('\n');
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::graph_store::GraphStore;

    #[test]
    fn test_parse_simple_match() {
        let pattern = parse_cypher("MATCH (a:Person) RETURN a").unwrap();
        assert_eq!(pattern.nodes.len(), 1);
        assert_eq!(pattern.nodes[0].var, "a");
        assert_eq!(pattern.nodes[0].label.as_deref(), Some("Person"));
        assert_eq!(pattern.returns, vec!["a"]);
    }

    #[test]
    fn test_parse_one_hop() {
        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) RETURN b.name").unwrap();
        assert_eq!(pattern.nodes.len(), 2);
        assert_eq!(pattern.edges.len(), 1);
        assert_eq!(pattern.edges[0].label.as_deref(), Some("KNOWS"));
        assert_eq!(pattern.edges[0].direction, EdgeDir::Out);
        assert_eq!(pattern.returns, vec!["b.name"]);
    }

    #[test]
    fn test_parse_variable_length() {
        let pattern =
            parse_cypher("MATCH (a)-[:KNOWS*1..3]->(b) WHERE b.name='Bob' RETURN b").unwrap();
        assert!(pattern.edges[0].is_variable_length());
        assert_eq!(pattern.edges[0].min_hops, 1);
        assert_eq!(pattern.edges[0].max_hops, 3);
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_parse_multi_hop() {
        let pattern =
            parse_cypher("MATCH (a)-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name").unwrap();
        assert_eq!(pattern.edges.len(), 2);
        assert_eq!(pattern.nodes.len(), 3);
        assert_eq!(pattern.edges[0].label.as_deref(), Some("AUTHORED"));
        assert_eq!(pattern.edges[1].label.as_deref(), Some("CITES"));
    }

    #[test]
    fn test_execute_one_hop() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) RETURN b.name").unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_variable_length() {
        let mut store = GraphStore::new();
        // Alice → Bob → Carol → Dave
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let carol = store.add_vertex(2, "Carol");
        let dave = store.add_vertex(3, "Dave");
        store.add_edge(alice, bob, "KNOWS");
        store.add_edge(bob, carol, "KNOWS");
        store.add_edge(carol, dave, "KNOWS");

        // *1..2 → Bob(1), Carol(2)
        let pattern = parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS*1..2]->(b) RETURN b").unwrap();
        let results = store.match_pattern(&pattern);
        let mut reached: Vec<&str> = results.iter().filter_map(|r| r.get("b")).collect();
        reached.sort();
        assert_eq!(reached, vec!["Bob", "Carol"]);
    }

    #[test]
    fn test_execute_multi_hop() {
        let mut store = GraphStore::new();
        // Alice -AUTHORED-> Paper1 -CITES-> Paper2
        let alice = store.add_vertex(0, "Alice");
        let paper1 = store.add_vertex(1, "Paper1");
        let paper2 = store.add_vertex(2, "Paper2");
        store.add_edge(alice, paper1, "AUTHORED");
        store.add_edge(paper1, paper2, "CITES");

        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("q"), Some("Paper2"));
    }

    #[test]
    fn test_shortest_path() {
        let mut store = GraphStore::new();
        let a = store.add_vertex(0, "A");
        let b = store.add_vertex(1, "B");
        let c = store.add_vertex(2, "C");
        let d = store.add_vertex(3, "D");
        store.add_edge(a, b, "R");
        store.add_edge(b, c, "R");
        store.add_edge(c, d, "R");
        store.add_edge(a, d, "DIRECT"); // 捷径

        // A 到 D 的最短路径应该是直接边
        let path = store.shortest_path(a, d).unwrap();
        assert_eq!(path.len(), 2); // A → D
        assert_eq!(path[0], a);
        assert_eq!(path[1], d);
    }

    // ═══════════════════════════════════════════════════════════
    //  WHERE 运算符扩展测试（>/</!=/OR/IN/LIKE）
    // ═══════════════════════════════════════════════════════════

    #[test]
    fn test_where_not_equal() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.name != 'Alice' RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_greater_than() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.age > 30 RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_or() {
        let pattern = parse_cypher(
            "MATCH (a:Person) WHERE a.name = 'Alice' OR a.name = 'Bob' RETURN a",
        )
        .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_and_with_comparison() {
        let pattern = parse_cypher(
            "MATCH (a:Person) WHERE a.age >= 18 AND a.age <= 65 RETURN a",
        )
        .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_in() {
        let pattern = parse_cypher(
            "MATCH (a:Person) WHERE a.name IN ('Alice', 'Bob', 'Carol') RETURN a",
        )
        .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_like() {
        let pattern =
            parse_cypher("MATCH (a:Person) WHERE a.name LIKE 'Al%' RETURN a").unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_where_complex_or_and() {
        // 混合优先级：AND 优先于 OR
        let pattern = parse_cypher(
            "MATCH (a:Person) WHERE a.age > 30 AND a.name = 'Bob' OR a.name = 'Carol' RETURN a",
        )
        .unwrap();
        assert!(pattern.where_clause.is_some());
    }

    #[test]
    fn test_execute_where_or() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // WHERE b.name = 'Bob' OR b.name = 'Carol' → 只匹配 Bob
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name = 'Bob' OR b.name = 'Carol' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_where_not_equal() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // WHERE b.name != 'Carol' → Bob 通过
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name != 'Carol' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].get("b"), Some("Bob"));
    }

    #[test]
    fn test_execute_where_in() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // IN 列表包含 Bob
        let pattern = parse_cypher(
            "MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name IN ('Bob', 'Carol') RETURN b",
        )
        .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);

        // IN 列表不包含 Bob
        let pattern = parse_cypher(
            "MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name IN ('Carol', 'Dave') RETURN b",
        )
        .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 0);
    }

    #[test]
    fn test_execute_where_like() {
        let mut store = GraphStore::new();
        let alice = store.add_vertex(0, "Alice");
        let bob = store.add_vertex(1, "Bob");
        let _ = store.add_edge(alice, bob, "KNOWS");

        // LIKE 'B%' 匹配 Bob
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name LIKE 'B%' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 1);

        // LIKE 'X%' 不匹配
        let pattern =
            parse_cypher("MATCH (a {name:'Alice'})-[:KNOWS]->(b) WHERE b.name LIKE 'X%' RETURN b")
                .unwrap();
        let results = store.match_pattern(&pattern);
        assert_eq!(results.len(), 0);
    }
}
