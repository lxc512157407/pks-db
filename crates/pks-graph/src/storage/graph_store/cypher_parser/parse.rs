use super::cursor::CypherParser;
use crate::storage::graph_store::pattern::{
    FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};
use std::collections::HashMap;

pub fn parse_cypher(input: &str) -> Result<GraphPattern, String> {
    let normalized = input.trim();
    if normalized.is_empty() {
        return Err("empty query".to_string());
    }

    let mut parser = CypherParser::new(normalized);
    parser.parse()
}
