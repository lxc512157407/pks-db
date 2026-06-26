//! merge.rs fill_defaults 单元测试（S1.27 迁移自 src/config/merge.rs）
//!
//! fill_defaults 是私有函数，按 plan1.md P10 方案，
//! 通过 PksConfig::load() public API 间接验证其行为。
use pks_db::config::PksConfig;

/// fill_defaults 不覆盖合法零值（bm25.b=0.0），且补全 version
#[test]
fn load_preserves_zero_bm25_b() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("zero.toml");
    std::fs::write(&path, "[bm25]\nk1 = 2.0\nb = 0.0\n").expect("写入失败");
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert!((cfg.bm25.b - 0.0).abs() < f32::EPSILON, "合法零值应保留");
    assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
    assert_eq!(cfg.version, 1, "version 应被 fill_defaults 填充");
}

/// fill_defaults 保留显式 version
#[test]
fn load_preserves_explicit_version() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("versioned.toml");
    std::fs::write(&path, "version = 1\n[bm25]\nk1 = 1.8\n").expect("写入失败");
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert_eq!(cfg.version, 1, "显式 version 不应被覆盖");
}
