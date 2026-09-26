//! A' 直通字节门测试（自 dispatch_post.rs 尾部测试块外置，内容 1:1）。
#[cfg(test)]
mod a_prime_gate_tests {
    use serde_json::json;
    use std::collections::HashMap;

    /// 对称性断言：出口门常量与入口门（pks-protocol validate.rs）同值。
    /// 两门各持一份字面量（跨 crate 引 const 会拉协议依赖，不值得），
    /// 用断言钉死同步——任一侧改动未跟随即测试红。
    #[test]
    fn a_prime_gate_symmetric_with_entry_gate() {
        // 入口门字面量口径：64MB×1.37（validate.rs 同式）
        let entry_gate: usize = (64u64 * 1024 * 1024 * 137 / 100) as usize;
        assert_eq!(
            crate::arrow_util::MAX_DATA_ARROW_B64_LEN, entry_gate,
            "出口门必须与入口门同值对称（64MB×1.37）"
        );
    }

    /// 门行为：超限返回 None（回退 JSON），不超限正常编码。
    /// 阈值参数化避免单测构造 64MB 数据。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn a_prime_gate_over_limit_returns_none() {
        let data: Vec<HashMap<String, serde_json::Value>> = vec![HashMap::from([
            ("id".into(), json!(1)),
            ("name".into(), json!("alice")),
        ])];
        let encoded = crate::arrow_util::encode_data_arrow(&data).expect("编码应成功");
        assert!(!encoded.is_empty());

        // 阈值小于产物长度 → None（回退 JSON 语义）
        assert!(crate::arrow_util::encode_data_arrow_bounded(&data, encoded.len() - 1).is_none());
        // 阈值恰等于产物长度 → 放行（边界含）
        assert!(crate::arrow_util::encode_data_arrow_bounded(&data, encoded.len()).is_some());
    }
}
