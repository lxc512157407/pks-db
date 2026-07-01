//! BugHunt Round 01 — fingerprint 边界/异常驱动测试
//!
//! 目标：测出真实 bug。聚焦【安全/正确性】维度。
//! 核心不变量：不同请求（不同 operation/table/filters/fields）必须产生不同指纹。
//! 当前 fingerprint 将各字段直接拼接进 hasher，缺少分隔符，导致拼接歧义碰撞。

use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// BUG #3：无分隔符拼接导致指纹碰撞
// -------------------------------------------------------------------------
// fingerprint 中 operation 与 table 直接拼接：operation.as_bytes() + table.as_bytes()。
// 于是 ("selec","tusers") 与 ("select","users") 喂给 hasher 的字节流完全相同 → 同一指纹。
// 不同请求共享指纹会导致缓存错误命中（数据正确性问题）。
// 期望：不同 (operation, table) 组合必须产生不同指纹。
// =========================================================================

fn empty_maps() -> (HashMap<String, serde_json::Value>, HashMap<String, Vec<String>>) {
    (HashMap::new(), HashMap::new())
}

/// 不同 (operation, table) 拼接歧义 → 当前产生相同指纹（暴露 bug）。
#[test]
fn bughunt_fingerprint_operation_table_concatenation_collision() {
    let (f, fs) = empty_maps();
    let fp1 = fingerprint("selec", "tusers", &f, &fs); // "selec"+"tusers" = "selectusers"
    let fp2 = fingerprint("select", "users", &f, &fs); //  "select"+"users" = "selectusers"
    assert_ne!(
        fp1, fp2,
        "BUG: 无分隔符拼接导致 (selec,tusers) 与 (select,users) 指纹碰撞"
    );
}

/// fields 区同样无分隔符拼接：table_name 与字段名拼接歧义。
#[test]
fn bughunt_fingerprint_fields_concatenation_collision() {
    let (f, _) = empty_maps();

    let mut fs1: HashMap<String, Vec<String>> = HashMap::new();
    fs1.insert("a".to_string(), vec!["bc".to_string()]); // "a"+"bc" = "abc"

    let mut fs2: HashMap<String, Vec<String>> = HashMap::new();
    fs2.insert("ab".to_string(), vec!["c".to_string()]); // "ab"+"c" = "abc"

    let fp1 = fingerprint("select", "t", &f, &fs1);
    let fp2 = fingerprint("select", "t", &f, &fs2);
    assert_ne!(
        fp1, fp2,
        "BUG: fields 无分隔符拼接导致 (a,[bc]) 与 (ab,[c]) 指纹碰撞"
    );
}

/// pattern_fingerprint 同样存在 operation/table 拼接歧义。
#[test]
fn bughunt_pattern_fingerprint_operation_table_collision() {
    let (f, fs) = empty_maps();
    let pf1 = pattern_fingerprint("inser", "table", &f, &fs); // "inser"+"table" = "inserttable"
    let pf2 = pattern_fingerprint("insert", "able", &f, &fs); //  "insert"+"able" = "insertable"
    assert_ne!(
        pf1, pf2,
        "BUG: pattern_fingerprint 无分隔符拼接导致 (inser,table) 与 (insert,able) 碰撞"
    );
}

// =========================================================================
// 正确性回归：相同输入必须产生相同指纹（确定性）
// =========================================================================

#[test]
fn bughunt_fingerprint_deterministic_same_input() {
    let (mut f, mut fs) = empty_maps();
    f.insert("status".to_string(), json!("active"));
    fs.insert("t".to_string(), vec!["a".to_string(), "b".to_string()]);
    let fp1 = fingerprint("select", "users", &f, &fs);
    let fp2 = fingerprint("select", "users", &f, &fs);
    assert_eq!(fp1, fp2, "相同输入指纹必须一致");
}

/// 相同语义、不同 filters 插入顺序 → 指纹必须一致（已排序，回归保护）。
#[test]
fn bughunt_fingerprint_independent_of_filter_insertion_order() {
    let mut f1: HashMap<String, serde_json::Value> = HashMap::new();
    f1.insert("a".to_string(), json!(1));
    f1.insert("b".to_string(), json!(2));
    let mut f2: HashMap<String, serde_json::Value> = HashMap::new();
    f2.insert("b".to_string(), json!(2));
    f2.insert("a".to_string(), json!(1));
    let fs = HashMap::new();
    let fp1 = fingerprint("select", "t", &f1, &fs);
    let fp2 = fingerprint("select", "t", &f2, &fs);
    assert_eq!(fp1, fp2, "filters 排序后指纹应与插入顺序无关");
}

/// pattern_fingerprint：同结构不同值 → 相同指纹（设计语义，回归保护）。
#[test]
fn bughunt_pattern_fingerprint_strips_values() {
    let mut f1: HashMap<String, serde_json::Value> = HashMap::new();
    f1.insert("age".to_string(), json!({"$gt": 10}));
    let mut f2: HashMap<String, serde_json::Value> = HashMap::new();
    f2.insert("age".to_string(), json!({"$gt": 999}));
    let fs = HashMap::new();
    let pf1 = pattern_fingerprint("select", "t", &f1, &fs);
    let pf2 = pattern_fingerprint("select", "t", &f2, &fs);
    assert_eq!(
        pf1, pf2,
        "pattern_fingerprint 去值后同结构应同指纹"
    );
}

/// 不同 operation 必须产生不同指纹（当 table 非空时，排除拼接歧义）。
#[test]
fn bughunt_fingerprint_different_operation_differs() {
    let (f, fs) = empty_maps();
    let fp1 = fingerprint("select", "users", &f, &fs);
    let fp2 = fingerprint("insert", "users", &f, &fs);
    assert_ne!(fp1, fp2);
}
