//! 属性匹配与过滤表达式求值（自 pattern_engine/mod.rs impl 块 1:1 下沉）。

use std::collections::{HashMap, HashSet};

use super::super::pattern::{CompareOp, FilterExpr, GraphPattern, MatchResult};
use super::super::types::{GraphStore, VertexId};

impl GraphStore {
    /// 检查节点属性约束。
    ///
    /// name 属性比较 vertex_label（label 就是 name）；
    /// 其他属性比较 vertex_props 中存储的实际值（vertex_property(vid, key)）。
    pub(crate) fn matches_props(
        &self,
        node: &super::super::pattern::NodePattern,
        vid: super::super::types::VertexId,
        vertex_label: &str,
    ) -> bool {
        for (key, val) in &node.props {
            if key == "name" {
                if val.as_str() != Some(vertex_label) {
                    return false;
                }
            } else {
                // 从 vertex_props 取实际属性值做比较
                if let Some(prop_val) = self.vertex_property(vid, key) {
                    // prop_val 是 ColumnValue，val 是 PropValue，分别取值比较
                    let matches = match (prop_val.as_str(), val) {
                        (Some(prop_s), super::super::pattern::PropValue::Str(val_s)) => prop_s == val_s,
                        _ => {
                            // 数值比较
                            let prop_n = prop_val.as_f64();
                            let val_n = match val {
                                super::super::pattern::PropValue::Int(i) => Some(*i as f64),
                                super::super::pattern::PropValue::Float(f) => Some(*f),
                                _ => None,
                            };
                            match (prop_n, val_n) {
                                (Some(a), Some(b)) => (a - b).abs() < f64::EPSILON,
                                _ => false,
                            }
                        }
                    };
                    if !matches {
                        return false;
                    }
                } else {
                    // 属性不存在 → 不匹配
                    return false;
                }
            }
        }
        true
    }

    /// 应用 WHERE 过滤
    pub(crate) fn apply_filters(
        &self,
        pattern: &GraphPattern,
        bindings: Vec<HashMap<String, VertexId>>,
    ) -> Vec<MatchResult> {
        let mut results = Vec::new();

        for binding in bindings {
            let pass = if let Some(ref expr) = pattern.where_clause {
                self.eval_filter(expr, &binding)
            } else {
                // 旧版 filters（向后兼容：全部 = 相等匹配的合取）
                let mut ok = true;
                for filter in &pattern.filters {
                    let vid = match binding.get(&filter.var) {
                        Some(&v) => v,
                        None => {
                            ok = false;
                            break;
                        }
                    };
                    let label = self.vertex_label(vid).unwrap_or("");
                    if filter.prop == "name" && filter.value.as_str() != Some(label) {
                        ok = false;
                        break;
                    }
                }
                ok
            };

            if pass {
                let mut mr = MatchResult::new();
                for (var, vid) in &binding {
                    if let Some(label) = self.vertex_label(*vid) {
                        mr.bind(var, label);
                    }
                }
                results.push(mr);
            }
        }

        results
    }

    /// 递归求值 WHERE 表达式树
    pub(crate) fn eval_filter(&self, expr: &FilterExpr, binding: &HashMap<String, VertexId>) -> bool {
        match expr {
            FilterExpr::And(left, right) => {
                self.eval_filter(left, binding) && self.eval_filter(right, binding)
            }
            FilterExpr::Or(left, right) => {
                self.eval_filter(left, binding) || self.eval_filter(right, binding)
            }
            FilterExpr::Compare {
                var,
                prop,
                op,
                value,
            } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                self.eval_compare(vid, prop, *op, value)
            }
            FilterExpr::In { var, prop, values } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                // name 特殊处理（映射到 vertex label）
                if prop == "name" {
                    let label = self.vertex_label(vid).unwrap_or("");
                    return values.iter().any(|v| v.as_str() == Some(label));
                }
                // 通用属性
                if let Some(col_val) = self.vertex_property(vid, prop) {
                    return values.iter().any(|v| self.prop_matches_column(v, col_val));
                }
                false
            }
            FilterExpr::Like { var, prop, pattern } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                let text = if prop == "name" {
                    self.vertex_label(vid).unwrap_or("").to_string()
                } else {
                    self.vertex_property(vid, prop)
                        .and_then(|cv| cv.as_str().map(|s| s.to_string()))
                        .unwrap_or_default()
                };
                like_match(&text, pattern)
            }
        }
    }

    /// 求值单个比较运算 var.prop op value
    fn eval_compare(
        &self,
        vid: VertexId,
        prop: &str,
        op: CompareOp,
        value: &super::super::pattern::PropValue,
    ) -> bool {
        // name 特殊处理（映射到 vertex label，不是存储属性）
        let actual_str: Option<String> = if prop == "name" {
            self.vertex_label(vid).map(|s| s.to_string())
        } else {
            self.vertex_property(vid, prop)
                .and_then(|cv| cv.as_str().map(|s| s.to_string()))
        };

        // 字符串比较
        if let Some(actual) = actual_str.as_deref()
            && let Some(expected) = value.as_str()
        {
            return match op {
                CompareOp::Eq => actual == expected,
                CompareOp::Ne => actual != expected,
                CompareOp::Gt => actual > expected,
                CompareOp::Lt => actual < expected,
                CompareOp::Ge => actual >= expected,
                CompareOp::Le => actual <= expected,
            };
        }

        // 数值比较
        if prop != "name"
            && let Some(col_val) = self.vertex_property(vid, prop)
        {
            let actual_f64 = col_val.as_f64();
            let expected_f64 = match value {
                super::super::pattern::PropValue::Int(i) => Some(*i as f64),
                super::super::pattern::PropValue::Float(f) => Some(*f),
                _ => None,
            };
            if let (Some(a), Some(b)) = (actual_f64, expected_f64) {
                return match op {
                    CompareOp::Eq => (a - b).abs() < f64::EPSILON,
                    CompareOp::Ne => (a - b).abs() >= f64::EPSILON,
                    CompareOp::Gt => a > b,
                    CompareOp::Lt => a < b,
                    CompareOp::Ge => a >= b,
                    CompareOp::Le => a <= b,
                };
            }
        }

        // 类型不匹配或属性不存在
        op == CompareOp::Ne
    }

    /// 检查 PropValue 是否等于 ColumnValue（用于 IN 匹配）
    fn prop_matches_column(
        &self,
        prop: &super::super::pattern::PropValue,
        col_val: &pks_common::column_value::ColumnValue,
    ) -> bool {
        use super::super::pattern::PropValue;
        match prop {
            PropValue::Str(s) => col_val.as_str() == Some(s.as_str()),
            PropValue::Int(i) => col_val.as_i64() == Some(*i),
            PropValue::Float(f) => col_val
                .as_f64()
                .map(|v| (v - f).abs() < f64::EPSILON)
                .unwrap_or(false),
            PropValue::Bool(b) => col_val.as_bool() == Some(*b),
        }
    }
}

/// SQL LIKE 模式匹配（% = 任意字符序列，_ = 单个字符，大小写不敏感）
pub(crate) fn like_match(text: &str, pattern: &str) -> bool {
    let text_lc = text.to_lowercase();
    let pattern_lc = pattern.to_lowercase();
    like_match_inner(text_lc.as_bytes(), pattern_lc.as_bytes())
}

/// LIKE 匹配递归核心（动态规划思路，O(n*m)）
fn like_match_inner(text: &[u8], pattern: &[u8]) -> bool {
    // 由于 % 匹配任意长度，使用迭代式匹配
    let mut ti = 0;
    let mut pi = 0;
    let mut star: Option<(usize, usize)> = None; // (pattern 位置 after %, text 位置 to retry)

    while ti < text.len() {
        if pi < pattern.len() {
            match pattern[pi] {
                b'%' => {
                    star = Some((pi + 1, ti));
                    pi += 1;
                    continue;
                }
                b'_' => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                c if c == text[ti] => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                _ => {}
            }
        }
        // 不匹配，尝试回溯到上一个 %
        if let Some((p_after_star, t_retry)) = star {
            pi = p_after_star;
            ti = t_retry + 1;
            star = Some((p_after_star, t_retry + 1));
        } else {
            return false;
        }
    }

    // 跳过尾部多余的 %
    while pi < pattern.len() && pattern[pi] == b'%' {
        pi += 1;
    }
    pi == pattern.len()
}
