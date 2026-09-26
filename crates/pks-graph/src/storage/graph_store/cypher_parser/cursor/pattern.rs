//! 模式解析面（自 cursor.rs 1:1 下沉）：parse 主流程 / 节点 / 边与变长范围。

use std::collections::HashMap;

use crate::storage::graph_store::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};

use super::CypherParser;

impl<'a> CypherParser<'a> {
    pub(crate) fn parse(&mut self) -> Result<GraphPattern, String> {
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
    pub(crate) fn parse_pattern_chain(&mut self, pattern: &mut GraphPattern) -> Result<(), String> {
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
    pub(crate) fn parse_node(&mut self) -> Result<NodePattern, String> {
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
    pub(crate) fn parse_edge_and_node(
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
    pub(crate) fn parse_range(&mut self) -> Result<(usize, usize), String> {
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
}
