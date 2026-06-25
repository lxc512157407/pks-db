//! 环境变量覆盖测试（铁律 20）
//!
//! 验证 PKS_<SECTION>_<FIELD> 环境变量能否正确覆盖 TOML 配置值，
//! 且非法值返回错误不静默回退。
//!
//! 注意：环境变量测试必须串行执行（env var 是进程级全局状态），
//! 使用互斥锁确保同一时间只有一个测试修改环境变量。
use pks_db::config::PksConfig;
use std::sync::Mutex;

// 全局环境变量锁 — 防止 cargo test 多线程并行测试时的竞态条件
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 环境变量覆盖全场景验证（覆盖、浮点、非法值、未设置）
#[test]
fn env_override_full_scenario() {
    // 先获取互斥锁，确保环境变量操作串行化
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Arrange — 基础 TOML 配置
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pks.toml");
    std::fs::write(&path, "[bitcask]\nregion_size_mb = 32\n[bm25]\nk1 = 1.5\n").expect("写入失败");

    // SAFETY: 持有 ENV_LOCK 互斥锁，确保没有其他线程同时修改环境变量，
    // 避免了环境变量操作的数据竞争，因此 unsafe 调用是安全的。
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
        std::env::remove_var("PKS_BM25_K1");
    }

    // Act 1 — 未设置环境变量时保持 TOML 值
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert_eq!(cfg.bitcask.region_size_mb, 32, "未设置时应保持 TOML 值");

    // Act 2 — 环境变量覆盖 u64 值
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::set_var("PKS_BITCASK_REGION_SIZE_MB", "128");
    }
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert_eq!(cfg.bitcask.region_size_mb, 128, "环境变量应覆盖 TOML");
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
    }

    // Act 3 — 环境变量覆盖 f32 值
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::set_var("PKS_BM25_K1", "2.5");
    }
    let cfg = PksConfig::load(&path).expect("加载失败");
    assert!(
        (cfg.bm25.k1 - 2.5).abs() < f32::EPSILON,
        "BM25 k1 应被环境变量覆盖为 2.5"
    );
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::remove_var("PKS_BM25_K1");
    }

    // Act 4 — 非法值返回错误
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::set_var("PKS_BITCASK_REGION_SIZE_MB", "not_a_number");
    }
    let result = PksConfig::load(&path);
    assert!(result.is_err(), "非法值应返回错误");
    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护
    unsafe {
        std::env::remove_var("PKS_BITCASK_REGION_SIZE_MB");
    }
}
