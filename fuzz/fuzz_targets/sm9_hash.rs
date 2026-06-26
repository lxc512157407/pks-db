//! SM9 哈希函数 Fuzz Harness
//!
//! 目标：100% 覆盖 SM9 hash 核心路径
//! - `hash_to_scalar()` - H1/H2 哈希转标量
//! - 输出范围验证 [1, n-1]（GB/T 38635.2-2020 §5.4.2.1）

#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm9::hash::hash_to_scalar;
use pks_db::crypto::ec::Sm9Curve;

fuzz_target!(|data: &[u8]| {
    let curve = Sm9Curve::params();
    
    // H1: ID 哈希
    if let Ok(h1) = hash_to_scalar(data, &curve.n) {
        // 验证输出范围 [1, n-1]
        assert!(!h1.is_zero(), "H1 不应为 0");
        assert!(h1.lt(&curve.n), "H1 应 < n");
    }
    
    // H2: 消息哈希
    let msg = if data.len() > 0 { data } else { b"" };
    if let Ok(h2) = hash_to_scalar(msg, &curve.n) {
        // 验证输出范围 [1, n-1]
        assert!(!h2.is_zero(), "H2 不应为 0");
        assert!(h2.lt(&curve.n), "H2 应 < n");
    }
    
    // 确定性验证：相同输入应得到相同输出
    if let Ok(h1a) = hash_to_scalar(data, &curve.n) {
        if let Ok(h1b) = hash_to_scalar(data, &curve.n) {
            assert_eq!(h1a, h1b, "相同输入应得到相同输出");
        }
    }
});
