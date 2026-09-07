//! PksDb backup/restore 故障注入测试（fail-rs，plan41 #7 按新模块扩 failpoint）。
//!
//! 路径口径：backup/restore 经 DsqpRequest 走协议层安全校验
//! （validate_backup_path，🟠-18.104：拒绝绝对路径/盘符/..），测试用
//! chdir 进 tempdir + 相对路径绕开——本组测试验证 failpoint 机制，
//! 路径校验语义由 pks-protocol/src/validate.rs 自有测试守卫。

#![cfg(feature = "failpoints")]

use crate::engine::PksDb;

/// fail-rs 的 fail::cfg 是进程级全局注册表：并行测试会互相武装/解除
/// 对方注入点。与 txn_journal_failpoints_tests 同款静态互斥锁强制串行。
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 校验契约只认相对路径（绝对路径/盘符是协议层拒收项）。进程级 chdir
/// 串行由 failpoint_lock 顺带保证（同一把锁内），备份落在 tempdir 里
/// 随目录清理。
fn with_relative_backup_scope(name: &str, f: impl FnOnce(&str)) {
    let _fp_guard = failpoint_lock();
    let dir = tempfile::tempdir().expect("tempdir");
    let prev = std::env::current_dir().expect("current_dir");
    std::env::set_current_dir(dir.path()).expect("chdir into tempdir");
    // .pksb 扩展名是协议校验硬性要求（防覆盖系统文件），tempdir 内相对路径
    let rel = format!("{}.pksb", name);
    f(&rel);
    std::env::set_current_dir(prev).expect("chdir back");
}

#[test]
fn test_engine_backup_failpoint_error_then_recover() {
    with_relative_backup_scope("bk", |path_str| {
        let db = PksDb::open_memory().expect("open_memory");

        // 注入备份失败 → 必须返回 Err
        fail::cfg("engine_backup", "return").unwrap();
        let r = db.backup(path_str);
        fail::cfg("engine_backup", "off").unwrap();
        assert!(r.is_err(), "注入 backup 失败必须返回 Err: {r:?}");

        // 解除注入后：备份成功（失败不得让备份通道永久损坏）
        let r = db.backup(path_str);
        assert!(r.is_ok(), "解除注入后 backup 应回复成功: {r:?}");
    });
}

#[test]
fn test_engine_restore_failpoint_error_db_still_alive() {
    with_relative_backup_scope("bk", |path_str| {
        let db = PksDb::open_memory().expect("open_memory");

        // 先做一份真备份（restore 失败注入不依赖备份内容是否合法——
        // 注入点在 restore 入口，早于任何文件读取）
        db.backup(path_str).expect("正常 backup");

        // 注入恢复失败 → 必须返回 Err
        fail::cfg("engine_restore", "return").unwrap();
        let r = db.restore(path_str);
        fail::cfg("engine_restore", "off").unwrap();
        assert!(r.is_err(), "注入 restore 失败必须返回 Err: {r:?}");

        // 关键：库不半死——restore 失败后 backup 通道仍可用
        let r = db.backup(path_str);
        assert!(r.is_ok(), "restore 失败后库应仍可服务（backup 复测）: {r:?}");
    });
}

/// 组合：backup+restore 双注入连续失败 → 全关后完全可用
#[test]
fn test_engine_backup_restore_combined_failures() {
    with_relative_backup_scope("bk2", |path_str| {
        let db = PksDb::open_memory().expect("open_memory");

        fail::cfg("engine_backup", "return").unwrap();
        fail::cfg("engine_restore", "return").unwrap();
        assert!(db.backup(path_str).is_err());
        assert!(db.restore(path_str).is_err());
        fail::cfg("engine_backup", "off").unwrap();
        fail::cfg("engine_restore", "off").unwrap();

        // 全关后完全可用
        db.backup(path_str).expect("backup 恢复");
        db.restore(path_str).expect("restore 恢复");
    });
}
