//! DSQP 更新操作解析模块
//!
//! 提供更新操作的解析功能，将 JSON 格式的更新操作
//! 转换为 UpdateOperation 枚举类型。

use super::types::UpdateOperation;

/// 解析更新操作（UpdateOperation）
///
/// 从 JSON 格式的更新操作中解析出具体的更新类型和参数。
/// 支持多种更新操作符，包括 $set, $unset, $add, $sub, $mul, $div, $inc, $dec。
///
/// # 参数
/// - `value`: JSON 格式的更新操作值
///
/// # 返回值
/// - `Some(UpdateOperation)`: 解析成功，返回对应的更新操作
/// - `None`: 无法识别的更新操作符或参数类型错误
///
/// # 示例
/// ```json
/// {"$set": 42}           // Set(42)
/// {"$inc": 5}            // Add(5) - 增加5
/// {"$inc": null}         // Inc - 增加1（向后兼容）
/// {"$mul": 2.5}          // Mul(2.5) - 乘以2.5
/// ```
pub fn parse_update_operation(value: &serde_json::Value) -> Option<UpdateOperation> {
    let map = value.as_object()?;
    // 按优先级顺序匹配第一个存在的算子键，替代原来的 8 段 if-else 链。
    // map.get 对 null 值也返回 Some(Null)，与原 contains_key 行为一致。
    for key in UPDATE_OP_KEYS {
        if let Some(v) = map.get(key) {
            return build_update_op(key, v);
        }
    }
    None
}

/// 已知更新算子键，按优先级排序（与原 if-else 链顺序一致）
const UPDATE_OP_KEYS: [&str; 8] = [
    "$set", "$unset", "$add", "$sub", "$mul", "$div", "$inc", "$dec",
];

/// 根据算子键构造 UpdateOperation
///
/// 数值型算子在值非数字时返回 None（与原 as_f64()? 一致）。
/// 特殊处理 $inc/$dec 以支持 MongoDB 语义：
/// - 带数值参数：{"$inc": 5} → Add(5) 增加5
/// - 无参数/null：{"$inc": null} → Inc 增加1（向后兼容）
fn build_update_op(key: &str, v: &serde_json::Value) -> Option<UpdateOperation> {
    Some(match key {
        "$set" => UpdateOperation::Set(v.clone()),
        "$unset" => UpdateOperation::Unset,
        "$add" => UpdateOperation::Add(v.as_f64()?),
        "$sub" => UpdateOperation::Sub(v.as_f64()?),
        "$mul" => UpdateOperation::Mul(v.as_f64()?),
        "$div" => UpdateOperation::Div(v.as_f64()?),
        // Bug修复：$inc/$dec 现在尊重参数值（MongoDB 语义）。
        // - 带数值参数：{"$inc": 5} → Add(5) 增加5；{"$dec": 3} → Sub(3) 减少3
        // - 无参数/null：{"$inc": null} → Inc 增加1（向后兼容旧语义）
        // 修复前 {"$inc": 5} 也只 +1（参数被静默丢弃），违反用户直觉。
        "$inc" => match v.as_f64() {
            Some(n) => UpdateOperation::Add(n),
            None => UpdateOperation::Inc,
        },
        "$dec" => match v.as_f64() {
            Some(n) => UpdateOperation::Sub(n),
            None => UpdateOperation::Dec,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_parse_set_operation() {
        let val = json!(42);
        let result = parse_update_operation(&json!({"$set": val}));
        assert!(matches!(result, Some(UpdateOperation::Set(_))));
    }

    #[test]
    fn test_parse_inc_with_number() {
        let result = parse_update_operation(&json!({"$inc": 5}));
        assert!(matches!(result, Some(UpdateOperation::Add(n)) if n == 5.0));
    }

    #[test]
    fn test_parse_inc_with_null() {
        let result = parse_update_operation(&json!({"$inc": serde_json::Value::Null}));
        assert!(matches!(result, Some(UpdateOperation::Inc)));
    }

    #[test]
    fn test_parse_dec_with_number() {
        let result = parse_update_operation(&json!({"$dec": 3}));
        assert!(matches!(result, Some(UpdateOperation::Sub(n)) if n == 3.0));
    }

    #[test]
    fn test_parse_mul_operation() {
        let result = parse_update_operation(&json!({"$mul": 2.5}));
        assert!(matches!(result, Some(UpdateOperation::Mul(n)) if n == 2.5));
    }

    #[test]
    fn test_parse_unset_operation() {
        let result = parse_update_operation(&json!({"$unset": true}));
        assert!(matches!(result, Some(UpdateOperation::Unset)));
    }

    /// L315 可达性验证：build_update_op 收到未知 key 时返回 None。
    #[test]
    fn build_update_op_unknown_key_returns_none() {
        let val = json!(42);
        let result = build_update_op("$unknown_future_op", &val);
        assert!(result.is_none(), "未知 key 应返回 None");
    }
}
