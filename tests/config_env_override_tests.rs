//! 环境变量覆盖测试（铁律 20）
//!
//! 验证 PKS_<SECTION>_<FIELD> 环境变量能否正确覆盖 TOML 配置值，
//! 且非法值返回错误不静默回退。
//!
//! 注意：环境变量测试必须串行执行（env var 是进程级全局状态），
//! 因此全部合并到一个测试函数中。
use pks_db::config::PksConfig;

/// 环境变量覆盖全场景验证（覆盖、浮点、非法值、未设置）
#[test]
fn env_override_full_scenario() {
    // Arrange — 基础 TOML 配置
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pks.toml");
    std::fs::write(&path, "[bitcask]\nregion_size_mb = 32\n[bm25]\nk1 = 1.5\n").expect("写入失败");

    // 确保环境变量初始为空
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
        std::env::remove_var("PKS_BM25_K1");
    }

    // Act 1 — 未设置环境变量时保持 TOML 值
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert_eq!(cfg.bitcask.region_size_mb, 32, "未设置时应保持 TOML 值");

    // Act 2 — 环境变量覆盖 u64 值
    unsafe {
        std::env::set_var("PKS_BITCASK_REGION_SIZE_MB", "128");
    }
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert_eq!(cfg.bitcask.region_size_mb, 128, "环境变量应覆盖 TOML");
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
    }

    // Act 3 — 环境变量覆盖 f32 值
    unsafe {
        std::env::set_var("PKS_BM25_K1", "2.5");
    }
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert!(
        (cfg.bm25.k1 - 2.5).abs() < f32::EPSILON,
        "BM25 k1 应被环境变量覆盖为 2.5"
    );
    unsafe {
        std::env::remove_var("PKS_BM25_K1");
    }

    // Act 4 — 非法值返回错误
    unsafe {
        std::env::set_var("PKS_BITCASK_REGION_SIZE_MB", "not_a_number");
    }
    let result = PksConfig::load(&path);
    assert!(result.is_err(), "非法值应返回错误");
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
    }
}
