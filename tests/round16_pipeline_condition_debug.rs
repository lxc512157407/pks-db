//! 调试 pipeline condition 的实际行为

use std::collections::HashMap;
use serde_json::json;

use pks_db::storage::pipeline_condition::WhenCondition;

/// 调试：数字字符串比较的实际行为
#[test]
fn debug_numeric_comparison() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".to_string(), json!({"count": 42}));

    // 测试1：带空格的格式
    let cond1 = WhenCondition::Expr("${step1.count} == 42".to_string());
    let result1 = cond1.evaluate(&ctx);
    println!("'${{step1.count}} == 42' => {}", result1);

    // 测试2：不带空格的格式
    let cond2 = WhenCondition::Expr("${step1.count}==42".to_string());
    let result2 = cond2.evaluate(&ctx);
    println!("'${{step1.count}}==42' => {}", result2);

    // 测试3：字符串字段
    ctx.insert("step2".to_string(), json!({"name": "alice"}));
    let cond3 = WhenCondition::Expr("${step2.name} == alice".to_string());
    let result3 = cond3.evaluate(&ctx);
    println!("'${{step2.name}} == alice' => {}", result3);

    // 测试4：布尔字段
    let cond4 = WhenCondition::Expr("${step2.name} == true".to_string());
    let result4 = cond4.evaluate(&ctx);
    println!("'${{step2.name}} == true' => {}", result4);

    // 检查resolve_legacy_var对数字的处理
    let data = ctx.get("step1").unwrap();
    let val = data.get("count").unwrap();
    println!("val type: {}", val);
    println!("val.as_f64(): {:?}", val.as_f64());
    println!("val.as_i64(): {:?}", val.as_i64());

    assert!(result1 || result2, "至少一种格式应该返回 true");
}

