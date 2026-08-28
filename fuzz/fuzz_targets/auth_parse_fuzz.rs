//! Fuzz target: pks-auth 认证头与策略字符串解析
//!
//! 覆盖两个不可信输入入口：
//! 1. `parse_sm9_scheme`——HTTP `Authorization: SM9 id=<identity>` 头解析
//!    （网络面，畸形头不得 panic）
//! 2. `RlsMode::parse`——RLS 模式配置字符串（含 Display/parse 往返不变式）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run auth_parse_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_auth::owner_stamp::RlsMode;
use pks_auth::sm9_auth::parse_sm9_scheme;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        // 1. SM9 Authorization 头解析——不 panic 即可（错误路径返回 Err）
        let _ = parse_sm9_scheme(s);

        // 2. RlsMode::parse + as_str 往返不变式：
        //    解析成功 ⇒ as_str 再 parse 必须成功且等于原值（canonical 表示）
        if let Some(mode) = RlsMode::parse(s) {
            let canonical = mode.as_str();
            let roundtrip = RlsMode::parse(canonical);
            assert!(
                roundtrip.is_some(),
                "RlsMode::parse({s:?}) = {mode:?} 但 canonical {canonical:?} 无法回解析"
            );
            assert_eq!(
                roundtrip,
                Some(mode),
                "RlsMode parse→as_str→parse 往返值不一致: {s:?}"
            );
        }
    }
});
