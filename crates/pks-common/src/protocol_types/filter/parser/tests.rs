use super::*;

use serde_json::json;



fn is_never_match(op: &FilterOp) -> bool {
    // BATCH-104 §一（2026-10-21）：数值范围算子的类型不匹配降级目标已从
    // Eq(Null)（语义 = 匹配 NULL 值行，会错误放行 NULL 行）改为
    // Between(NaN, NaN)（真永假）。其余算子的降级仍走 Eq(Null)。
    match op {
        FilterOp::Eq(Value::Null) => true,
        FilterOp::Between(lo, hi) if lo.is_nan() && hi.is_nan() => true,
        _ => false,
    }
}



// ===== mutants grad2 补测（plan41 第 37 轮）：build_simple_op 降级矩阵 =====

// 首跑 missed 32 条集中在各操作符的类型不匹配降级分支（mismatch = Eq(Null)）。



#[test]

fn build_simple_op_type_mismatch_degrades_to_never_match() {

    // 每个操作符的非法值类型 → Eq(Null)（永不匹配，安全默认）

    assert!(is_never_match(&build_simple_op("$in", &json!("not-array"))));

    assert!(is_never_match(&build_simple_op("$nin", &json!(42))));

    assert!(is_never_match(&build_simple_op("$like", &json!(1))));

    assert!(is_never_match(&build_simple_op("$not_like", &json!([1]))));

    assert!(is_never_match(&build_simple_op("$is_null", &json!("yes"))));

    assert!(is_never_match(&build_simple_op("$exists", &json!(1))));

    assert!(is_never_match(&build_simple_op("$contains", &json!(1))));

    assert!(is_never_match(&build_simple_op("$type", &json!(1))));

    assert!(is_never_match(&build_simple_op("$regex", &json!(1))));

}



#[test]

fn build_simple_op_happy_paths() {

    assert!(matches!(build_simple_op("$in", &json!([1, 2])), FilterOp::In(_)));

    assert!(matches!(build_simple_op("$nin", &json!([1])), FilterOp::Nin(_)));

    assert!(matches!(build_simple_op("$ne", &json!(5)), FilterOp::Ne(_)));

    assert!(matches!(build_simple_op("$like", &json!("a%")), FilterOp::Like(_)));

    assert!(matches!(build_simple_op("$not_like", &json!("a%")), FilterOp::NotLike(_)));

    assert!(matches!(build_simple_op("$is_null", &json!(true)), FilterOp::IsNull(true)));

    assert!(matches!(build_simple_op("$exists", &json!(false)), FilterOp::Exists(false)));

    assert!(matches!(build_simple_op("$contains", &json!("x")), FilterOp::Contains(_)));

    assert!(matches!(build_simple_op("$type", &json!("number")), FilterOp::Type(_)));

    assert!(matches!(build_simple_op("$all", &json!([1])), FilterOp::All(_)));

}



#[test]

fn build_simple_op_regex_dry_run_guards() {

    // 🟠-17.21 parse 期防护：合法 → Regex；编译失败/超长 → Eq(Null)

    assert!(matches!(build_simple_op("$regex", &json!("^ab+c$")), FilterOp::Regex(_)));

    assert!(is_never_match(&build_simple_op("$regex", &json!("(?P<"))));

    assert!(is_never_match(&build_simple_op("$regex", &json!("a".repeat(300)))));

    // 256 边界内合法模式正常通过

    assert!(matches!(

        build_simple_op("$regex", &json!(format!("^{}$", "a".repeat(200)))),

        FilterOp::Regex(_)

    ));

    // size_limit 边界：a{20000} 编译体积约 40KB+（10MB 内正常，

    // 10*1024+1024=11264 / 10+1024+1024 等算术 mutant 下编译失败→Eq(Null)）

    assert!(

        matches!(build_simple_op("$regex", &json!("a{20000}")), FilterOp::Regex(_)),

        "a{{20000}} 编译体积远小于 10MB size_limit，应正常编译"

    );

    // 1MB mutant 杀手：a{200000} 编译体积 1-2MB（10MB 内正常，

    // 10+1024*1024≈1MB mutant 下编译失败→Eq(Null)）

    assert!(

        matches!(build_simple_op("$regex", &json!("a{200000}")), FilterOp::Regex(_)),

        "a{{200000}} 编译体积在 10MB size_limit 内，应正常编译"

    );

}



#[test]

fn build_simple_op_in_list_limit_guard() {

    // Bug 8 防护：>10000 元素降级 Eq(Null)；恰边界 10000 正常

    let huge: Vec<Value> = (0..10_001).map(Value::from).collect();

    assert!(is_never_match(&build_simple_op("$in", &Value::Array(huge))));

    let ok: Vec<Value> = (0..10_000).map(Value::from).collect();

    assert!(matches!(build_simple_op("$in", &Value::Array(ok)), FilterOp::In(_)));

    // $all 同款上限

    let huge_all: Vec<Value> = (0..10_001).map(Value::from).collect();

    assert!(is_never_match(&build_simple_op("$all", &Value::Array(huge_all))));

}



#[test]

fn parse_numeric_op_string_coercion_and_mismatch() {

    // DSQP §7.1：字符串数字 parse 期转数值（eval 链零改动）

    assert!(matches!(

        parse_numeric_op(&json!("26"), FilterOp::Gt, "$gt"),

        FilterOp::Gt(v) if v == 26.0

    ));

    assert!(matches!(

        parse_numeric_op(&json!(26), FilterOp::Lt, "$lt"),

        FilterOp::Lt(v) if v == 26.0

    ));

    // plan66 S9（2026-10-22，BATCH-104 §一 retire_when 兑现）：非数字字符串
    // **不再永假**——转 Str* 字符串范围变体（字典序承载，ISO 日期串等可比较
    // 字符串域；行级 eval 对非字符串值恒 false，fail-closed 方向不变）。
    assert!(is_str_range(&parse_numeric_op(&json!("abc"), FilterOp::Gt, "$gt")));

    assert!(matches!(

        parse_numeric_op(&json!("2024-02-29"), FilterOp::Lte, "$lte"),

        FilterOp::StrLte(v) if v == "2024-02-29"

    ));

    // 非字符串类型（数组/bool）：仍永假降级

    assert!(is_never_match(&parse_numeric_op(&json!([1]), FilterOp::Gt, "$gt")));

    assert!(is_never_match(&parse_numeric_op(&json!(true), FilterOp::Lt, "$lt")));

}

/// S9 辅助：任一字符串范围变体
fn is_str_range(op: &FilterOp) -> bool {
    matches!(
        op,
        FilterOp::StrGt(_)
            | FilterOp::StrGte(_)
            | FilterOp::StrLt(_)
            | FilterOp::StrLte(_)
            | FilterOp::StrBetween(_, _)
    )
}

#[test]
fn parse_str_range_ops_s9() {    // $between 双字符串界 → StrBetween 字典序闭区间
    assert!(matches!(
        parse_between_op(&[json!("1996-01-01"), json!("1999-12-31")]),
        FilterOp::StrBetween(ref lo, ref hi) if lo == "1996-01-01" && hi == "1999-12-31"
    ));
    // $gte + $lte 字符串互补对 → StrBetween（numeric_to_between 合并）
    let ops = vec![
        parse_numeric_op(&json!("a"), FilterOp::Gte, "$gte"),
        parse_numeric_op(&json!("z"), FilterOp::Lte, "$lte"),
    ];
    assert!(matches!(
        numeric_to_between(&ops),
        Some(FilterOp::StrBetween(ref lo, ref hi)) if lo == "a" && hi == "z"
    ));
    // 数字互补对仍合并 Between（既有行为不变）
    let num = vec![FilterOp::Gte(1.0), FilterOp::Lte(9.0)];
    assert!(matches!(numeric_to_between(&num), Some(FilterOp::Between(_, _))));
    // 混合（字符串 + 数字）不合并 → 走 AllOf 精确求值路径
    let mixed = vec![
        parse_numeric_op(&json!("a"), FilterOp::Gte, "$gte"),
        FilterOp::Lte(9.0),
    ];
    assert!(numeric_to_between(&mixed).is_none());
}

/// plan66 S9：translator 同字段互斥等值兜底产物 `{"$and": [...]}` 的解析锚
/// （路由 pin 实锤的 `f1 = TRUE AND f1 = FALSE` 形态——AND 分支交集求值）。
#[test]
fn parse_and_json_branches_s9() {
    let op = parse_filter("$and", &json!([{"f1": true}, {"f1": false}]));
    match op {
        FilterOp::And(branches) => {
            assert_eq!(branches.len(), 2);
            assert!(matches!(branches[0][0].1, FilterOp::Eq(_)));
            assert!(matches!(branches[1][0].1, FilterOp::Eq(_)));
        }
        other => panic!("expected FilterOp::And, got {other:?}"),
    }
}



#[test]

fn parse_near_op_forms_and_guards() {

    // [x,y] 默认 k=10；[x,y,k] 自定义

    assert!(matches!(

        parse_near_op(json!([1.0, 2.0]).as_array().unwrap()),

        FilterOp::Near(1.0, 2.0, 10)

    ));

    assert!(matches!(

        parse_near_op(json!([1.0, 2.0, 50]).as_array().unwrap()),

        FilterOp::Near(1.0, 2.0, 50)

    ));

    // 元素数非法 / 坐标非数字 → Eq(Null)

    assert!(is_never_match(&parse_near_op(json!([1.0]).as_array().unwrap())));

    assert!(is_never_match(

        &parse_near_op(json!([1.0, 2.0, 3.0, 4.0]).as_array().unwrap())

    ));

    assert!(is_never_match(&parse_near_op(json!(["a", "b"]).as_array().unwrap())));

}



#[test]

fn parse_logical_array_op_shapes() {

    let mut cond = 0usize;

    // 数组 of object → Or（组间 OR）

    let or = parse_logical_array_op(

        "$or",

        &json!([{"age": {"$gt": 18}}, {"city": "BJ"}]),

        0,

        &mut cond,

    );

    assert!(matches!(or, Some(FilterOp::Or(_))));

    // $and 同款

    let and = parse_logical_array_op(

        "$and",

        &json!([{"age": {"$gt": 18}}, {"city": "BJ"}]),

        0,

        &mut cond,

    );

    assert!(matches!(and, Some(FilterOp::And(_))));

    // 非数组 → None（落回其他解析路径）

    assert!(parse_logical_array_op("$or", &json!("x"), 0, &mut cond).is_none());

}

// ===== 59 missed 第二批补测（第 37 轮四续）=====



#[test]

fn parse_logical_array_op_nor_arm() {

    let mut cond = 0usize;

    let nor = parse_logical_array_op(

        "$nor",

        &json!([{"age": {"$gt": 18}}]),

        0,

        &mut cond,

    );

    assert!(matches!(nor, Some(FilterOp::Nor(_))), "$nor 数组应产出 Nor");

}



#[test]

fn check_filter_limits_exact_boundary() {

    // 63 行 > 与 >= mutant 区分输入：cond_count 恰达 MAX 时（第 MAX 次）

    // 正常语义 > 不触发（只在 MAX+1 次触发），>= mutant 会提前触发

    let mut cond = MAX_TOTAL_CONDITIONS - 1;

    let r = check_filter_limits("k", &mut cond, 0);

    assert!(r.is_none(), "第 MAX 次调用（count==MAX）不应触发上限（>语义）");

    assert_eq!(cond, MAX_TOTAL_CONDITIONS);

    // 第 MAX+1 次触发降级

    let r2 = check_filter_limits("k", &mut cond, 0);

    assert!(r2.is_some(), "第 MAX+1 次调用应触发上限降级");

}



#[test]

fn check_filter_limits_depth_boundary() {

    // 72 行 >= 与 < mutant：depth 恰为 MAX_FILTER_DEPTH 时触发

    let mut cond = 0usize;

    let r = check_filter_limits("k", &mut cond, MAX_FILTER_DEPTH);

    assert!(r.is_some(), "depth == MAX_FILTER_DEPTH 应触发降级");

    let r2 = check_filter_limits("k", &mut cond, MAX_FILTER_DEPTH - 1);

    assert!(r2.is_none(), "depth == MAX-1 不应触发");

}



#[test]

fn check_filter_limits_increments_counter() {

    // 检查调用递增计数器（而非触发上限）

    let mut cond = 0usize;

    // 前 5 次不触发上限（MAX_TOTAL_CONDITIONS=10000）

    for _ in 0..5 {

        let r = check_filter_limits("k", &mut cond, 0);

        assert!(r.is_none(), "前几次应返回 None（未超限）");

    }

    assert_eq!(cond, 5, "每次调用 cond_count += 1");

    // 第 10001 次才触发上限（10000 + 1）

    for i in 5..10002 {

        let r = check_filter_limits("k", &mut cond, 0);

        if i == 10001 {

            assert!(matches!(r, Some(FilterOp::Eq(Value::Null))), "第10001次应触发上限");

        }

    }

}

#[test]

fn check_filter_limits_depth_cap() {

    // depth >= MAX_FILTER_DEPTH 时降级（replace >= with < mutant）

    let mut cond = 0usize;

    // 模拟递归深度超限（MAX_FILTER_DEPTH 约 32-64，测 100 层）

    let r = check_filter_limits("k", &mut cond, 200);

    assert!(matches!(r, Some(FilterOp::Eq(Value::Null))), "深度超限应降级");

}



#[test]

fn parse_logical_object_op_all_arms() {

    let mut cond = 0usize;

    // $or Object 形态

    let or_map = json!({"$or": [{"a": 1}]}).as_object().unwrap().clone();

    assert!(matches!(

        parse_logical_object_op("$or", &or_map, 0, &mut cond),

        Some(FilterOp::Or(_))

    ));

    // $and Object 形态

    let and_map = json!({"$and": [{"a": 1}]}).as_object().unwrap().clone();

    assert!(matches!(

        parse_logical_object_op("$and", &and_map, 0, &mut cond),

        Some(FilterOp::And(_))

    ));

    // $not Object 形态

    let not_map = json!({"$not": {"a": 1}}).as_object().unwrap().clone();

    assert!(matches!(

        parse_logical_object_op("$not", &not_map, 0, &mut cond),

        Some(FilterOp::Not(_))

    ));

    // 未知 key → None

    assert!(parse_logical_object_op("$whatever", &or_map, 0, &mut cond).is_none());

}



#[test]

fn parse_logical_object_op_eq_null_contagion() {

    let mut cond = 0usize;

    // 含 Eq(Null) 分支的 $or → contains_eq_null 触发整体降级 Eq(Null)

    let map = json!({"$or": [{"a": null}]}).as_object().unwrap().clone();

    let op = parse_logical_object_op("$or", &map, 0, &mut cond);

    assert!(matches!(op, Some(FilterOp::Eq(Value::Null))), "Eq(Null) 传染");

}



// ===== 顶层 $not 三形态回归（6beb2a43 守卫写反成死代码的教训）=====



#[test]

fn top_level_not_standard_form_parses_to_not() {

    // 标准形态 {"$not": {cond}}：value 即条件对象 → Not([(score, Eq(30))])

    let op = parse_filter("$not", &json!({"score": 30}));

    match op {

        FilterOp::Not(conds) => {

            assert_eq!(conds.len(), 1);

            assert_eq!(conds[0].0, "score");

            assert!(matches!(conds[0].1, FilterOp::Eq(ref v) if v == &json!(30)));

        }

        other => panic!("标准形态应产出 Not，实际 {:?}", other),

    }

}



#[test]

fn top_level_not_with_range_cond_parses_to_not() {

    // 标准形态 + 范围子条件：内层照常走 match_object_operator → Gte

    let op = parse_filter("$not", &json!({"score": {"$gte": 30}}));

    match op {

        FilterOp::Not(conds) => {

            assert!(matches!(conds[0].1, FilterOp::Gte(v) if v == 30.0));

        }

        other => panic!("标准形态(范围)应产出 Not，实际 {:?}", other),

    }

}



#[test]

fn top_level_not_malformed_inner_stays_eq() {

    // 畸形输入 {"$not": {"$not": "str"}}（内层同名键非对象）：

    // parse_logical_object_op 返回 None，guard 排除 → Eq(整对象) 降级，

    // 不得产出 Not（否则 row.get("$not")=None 取反成"匹配所有行"）

    let op = parse_filter("$not", &json!({"$not": "str"}));

    assert!(

        matches!(op, FilterOp::Eq(ref v) if v == &json!({"$not": "str"})),

        "畸形输入应保持 Eq(整对象) 降级"

    );

}



#[test]

fn top_level_not_double_nested_object_form_still_not() {

    // 双重嵌套对象形态（兼容路径）：仍由 parse_logical_object_op 消费

    let op = parse_filter("$not", &json!({"$not": {"score": 30}}));

    assert!(matches!(op, FilterOp::Not(_)), "双重嵌套对象形态应产出 Not");

}



#[test]

fn top_level_not_non_object_value_stays_eq() {

    // 非对象值 {"$not": "str"}：不进 Object 分支 → Eq(整值)

    let op = parse_filter("$not", &json!("str"));

    assert!(matches!(op, FilterOp::Eq(ref v) if v == &json!("str")));

}



#[test]

fn parse_between_op_both_bounds() {

    // (Some, Some) match arm + 恰 2 元素边界（!= -> == mutant）

    assert!(matches!(

        parse_between_op(json!([1.0, 10.0]).as_array().unwrap()),

        FilterOp::Between(lo, hi) if lo == 1.0 && hi == 10.0

    ));

    // 非 2 元素 → Eq(Null)

    assert!(is_never_match(&parse_between_op(json!([1.0]).as_array().unwrap())));

    assert!(is_never_match(&parse_between_op(json!([1.0, 2.0, 3.0]).as_array().unwrap())));

    // 元素非数字 → Eq(Null)

    assert!(is_never_match(&parse_between_op(json!(["a", 2.0]).as_array().unwrap())));

}



#[test]

fn try_nor_op_object_form() {

    let mut cond = 0usize;

    let map = json!({"$nor": [{"a": 1}]}).as_object().unwrap().clone();

    assert!(matches!(try_nor_op(&map, 0, &mut cond), Some(FilterOp::Nor(_))));

    // 无 $nor 键 → None

    let empty = json!({"a": 1}).as_object().unwrap().clone();

    assert!(try_nor_op(&empty, 0, &mut cond).is_none());

}



#[test]

fn build_simple_op_all_list_limit_guard() {

    // match guard arr.len() <= MAX_IN_LIST_ITEMS（replace with true mutant）

    let ok: Vec<Value> = (0..10_000).map(Value::from).collect();

    assert!(matches!(build_simple_op("$all", &Value::Array(ok)), FilterOp::All(_)));

}



#[test]

fn build_simple_op_regex_size_limit_arithmetic() {

    // 481 行 10 * 1024 * 1024 算术 mutants：合法模式必须编译成功返回 Regex

    assert!(matches!(

        build_simple_op("$regex", &json!("^(a|b)+c$")),

        FilterOp::Regex(_)

    ));

    assert!(matches!(

        build_simple_op("$regex", &json!("(?i)hello")),

        FilterOp::Regex(_)

    ));

}


// plan66 S7（2026-10-22）：$eq 显式算子回归锚——映射批此前无 $eq 项，
// `{"col": {"$eq": v}}` 落兜底 Eq(整对象) 恒 false → 静默空集。
#[test]
fn build_simple_op_eq_explicit_matches_scalar() {
    use crate::protocol_types::FilterOp;
    let mut cond = 0usize;
    let op = super::parse_filter_depth(
        "id",
        &serde_json::json!({"$eq": 1}),
        0,
        &mut cond,
    );
    assert!(matches!(op, FilterOp::Eq(ref v) if v == &serde_json::json!(1)), "{op:?}");
}
