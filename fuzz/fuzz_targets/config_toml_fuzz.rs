//! Fuzz target: pks-config TOML 配置文件解析
//!
//! 覆盖运维面：`PksConfig::load` 读 TOML 配置（含 serde_ignored 未知字段
//! 检测、env 覆盖链）。畸形/恶意配置文件必须返回结构化 Err，不得 panic。
//!
//! 不变式：加载成功 ⇒ 返回的配置是完整对象（后续消费方拿到的字段类型
//! 由 serde 保证；这里防的是 Deserializer 层 panic 与路径混淆）。
//!
//! 实现注：load 吃文件路径，harness 用 tempfile 落盘再读。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run config_toml_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_config::config::PksConfig;

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    // TOML 必须是 UTF-8 文本；非 UTF-8 直接跳过（load 内部 read_to_string 会报错，
    // 这里显式短路避免 harness 层重复错误路径）
    if std::str::from_utf8(data).is_err() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir 创建失败");
    let path = dir.path().join("fuzz.toml");

    if std::fs::write(&path, data).is_err() {
        return;
    }
    // load_without_env 语义：fuzz 环境不希望被真实环境变量干扰结果
    // （env 覆盖会让同样的输入产生不同结果，破坏可复现性）。
    let _ = PksConfig::load_without_env(&path);
});
