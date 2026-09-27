//! context_foreign_meta_tests（自 context.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

fn ctx() -> PksSessionContext {
    let db = crate::engine::PksDb::open_memory().expect("open");
    PksSessionContext::new(&db)
}

#[test]
fn foreign_table_registry_empty_start() {
    let c = ctx();
    assert!(c.list_foreign_tables().is_empty(), "空库无外表");
    assert!(!c.is_foreign_table("ghost"), "未注册非外表");
    assert!(c.get_foreign_table_meta("ghost").is_none());
    assert!(c.get_foreign_provider("ghost").is_none());
}

#[test]
fn session_context_available() {
    let c = ctx();
    let _ = c.session_context();
}
