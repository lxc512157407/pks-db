//! seal_column_chunk_if_enabled 的"启用但缺 provider"错误路径。
//!
//! 必须独立成文件（§11.48 审计）：column_chunk_secure.rs 的 PAX_PROVIDER 是
//! 进程级缓存（首个成功构造后恒走 fast path，不再查环境变量——column_chunk_secure.rs:35
//! 注释明示的有意设计）。若与 full_roundtrip 同文件同进程，后者先固化缓存，
//! 本测试的"清环境变量 → 构造失败"前提被缓存击穿，crypto-gm 面必败。
//! 集成测试每个文件是独立进程，天然隔离。
//!
//! 双面语义：
//! - 默认面：provider_from_env() 恒 None → 缓存永远空 → 必然走错误路径
//! - crypto-gm 面：未设 PKSDB_SECURE_RECORD → 首次构造失败 → 同样走错误路径

use pks_storage::column_chunk_secure::seal_column_chunk_if_enabled;
use serial_test::serial;

/// 启用 secure_pax 但缺少 SecureRecord provider 时应返回错误。
#[test]
#[serial]
fn seal_if_enabled_no_provider_returns_error() {
    unsafe {
        std::env::set_var("PKSDB_SECURE_PAX", "1");
        std::env::remove_var("PKSDB_SECURE_RECORD");
    }
    let result = seal_column_chunk_if_enabled(b"data");
    assert!(result.is_err(), "缺少 provider 应返回错误");
    unsafe { std::env::remove_var("PKSDB_SECURE_PAX") };
}
