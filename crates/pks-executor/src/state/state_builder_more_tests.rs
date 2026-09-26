use crate::DsqpExecutor;
use std::sync::Arc;

fn base() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    DsqpExecutor::new(storage)
}

#[test]
fn builder_chains_all_dimensions() {
    // 全链 builder：每一环返回 Self 可链式（编译期 + 运行期不 panic）
    let e = base()
        .with_admin_enabled(true)
        .with_rls_config(crate::auth::RlsConfig::default());
    let _ = e;
}

#[test]
fn admin_toggle_states() {
    let on = base().with_admin_enabled(true);
    let off = base().with_admin_enabled(false);
    let _ = (on, off);
}
