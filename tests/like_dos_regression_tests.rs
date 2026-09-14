//! $like 通配符匹配 DoS 回归锁（plan41 §11.25）
//!
//! 历史（2026-09-13 第 37 轮登记，2026-09-15 §11.25 修复）：
//! 旧递归回溯实现对 `%b%b%b...c` 模式 × 400 字符输入组合爆炸——
//! 实测单次匹配 >240s 未完成（MAX_DEPTH=64 只限递归深度不拦每层 O(n) 回溯）。
//! 修复 = 贪心双指针 + 最近锚点回退（O(n×m) 上界），本测试锁死修复不回退。
#[test]
fn like_backtracking_bomb_bounded() {
    let s = "b".repeat(400);
    // 11 个 %b + c 结尾（s 无 c）——旧实现最坏失败回溯，240s 跑不完
    let pattern = "%b%b%b%b%b%b%b%b%b%b%bc";
    let cv = pks_common::value::CompactValue::String(s.clone());
    let start = std::time::Instant::now();
    let r = pks_common::backend_utils::utils::filter::eval_filter_op(
        &cv,
        &pks_common::protocol_types::FilterOp::Like(pattern.to_string()),
    );
    let elapsed = start.elapsed();
    assert!(!r, "s has no c: must not match");
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "LIKE must be bounded: pattern len={} s len={} took {elapsed:?}",
        pattern.len(),
        s.len()
    );
}

/// 语义回归：修复不得改变正常匹配语义（前缀/中缀/后缀/单字符）
#[test]
fn like_semantics_preserved() {
    use pks_common::backend_utils::utils::filter::eval_filter_op;
    use pks_common::protocol_types::FilterOp;
    use pks_common::value::CompactValue;

    let like = |s: &str, p: &str| {
        eval_filter_op(
            &CompactValue::String(s.to_string()),
            &FilterOp::Like(p.to_string()),
        )
    };
    // 前缀/后缀/包含
    assert!(like("hello", "he%"));
    assert!(like("hello", "%lo"));
    assert!(like("hello", "%ell%"));
    // 单字符通配
    assert!(like("hello", "h_llo"));
    assert!(!like("hllo", "h_llo"));
    // 全 % 吞任意（§11.25 新校准语义）
    assert!(like("anything", "%"));
    // 精确匹配（无通配符）
    assert!(like("exact", "exact"));
    assert!(!like("exact ", "exact"));
    // UTF-8 字符语义：_ 匹配一个字符（中文三字节按 1 字符）
    assert!(like("中文", "中_"));
    assert!(!like("中文", "中__"));
    // FilterValue 变体无关性
    let fv = FilterOp::Like("%ell%".to_string());
    assert!(eval_filter_op(&CompactValue::String("hello".to_string()), &fv));
}
