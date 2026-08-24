/// Zone Map 查询条件，用于查询裁剪。
#[derive(Debug, Clone)]
pub enum ZoneMapCondition {
    /// field > value
    Gt(serde_json::Value),
    /// field >= value
    Gte(serde_json::Value),
    /// field < value
    Lt(serde_json::Value),
    /// field <= value
    Lte(serde_json::Value),
    /// field between low and high（包含两端）
    Between(serde_json::Value, serde_json::Value),
    /// field = value（精确匹配）
    Eq(serde_json::Value),
}

impl ZoneMapCondition {
    /// 检查此条件是否可能匹配 [min, max] 范围内的任何记录。
    /// 如果无法确定排除匹配则返回 true。
    pub fn might_match(&self, min: &serde_json::Value, max: &serde_json::Value) -> bool {
        match self {
            ZoneMapCondition::Gt(v) => compare_values(max, v) == std::cmp::Ordering::Greater,
            ZoneMapCondition::Gte(v) => compare_values(max, v) != std::cmp::Ordering::Less,
            ZoneMapCondition::Lt(v) => compare_values(min, v) == std::cmp::Ordering::Less,
            ZoneMapCondition::Lte(v) => compare_values(min, v) != std::cmp::Ordering::Greater,
            ZoneMapCondition::Between(lo, hi) => {
                compare_values(min, hi) != std::cmp::Ordering::Greater
                    && compare_values(max, lo) != std::cmp::Ordering::Less
            }
            ZoneMapCondition::Eq(v) => {
                compare_values(min, v) != std::cmp::Ordering::Greater
                    && compare_values(max, v) != std::cmp::Ordering::Less
            }
        }
    }
}

/// 比较两个 JSON 值用于 Zone Map。
/// 支持 I64（精确）和 F64 比较。不可比较类型返回 Equal（无法裁剪）。
fn compare_values(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(an), Value::Number(bn)) => {
            // 优先 i64 精确比较（避免 >2^53 的整数走 f64 丢精度）
            if let (Some(ai), Some(bi)) = (an.as_i64(), bn.as_i64()) {
                return ai.cmp(&bi);
            }
            let af = an.as_f64().unwrap_or(0.0);
            let bf = bn.as_f64().unwrap_or(0.0);
            af.partial_cmp(&bf).unwrap_or(std::cmp::Ordering::Equal)
        }
        (Value::String(as_), Value::String(bs)) => as_.cmp(bs),
        _ => std::cmp::Ordering::Equal,
    }
}
