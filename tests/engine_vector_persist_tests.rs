//! engine/vector_persist.rs coverage-driven tests
//!
//! Targets: src/engine/vector_persist.rs (save_vector_stores / load_vector_stores).
//!
//! Strategy: vector_persist operates on DsqpExecutor's internal vector_stores
//! and is a private module, so we test indirectly via PksDb public API:
//! - persist_dir=None → save Ok(())/load return (memory mode, no-op branches)
//! - persist_dir=Some(dir) without vectors/ → load early-return branch
//!
//! Note: the actual .pksv binary persistence format is comprehensively covered
//! by plan0_vector_persist_tests.rs (11 tests on storage::vector::save_store /
//! load_store). The save file-writing branch here requires vector_stores to be
//! populated (needs HNSW min-node threshold) and is exercised end-to-end by
//! plan0_vector_coverage_tests.rs / multi_instance_tests.rs.

use pks_db::config::PksConfig;
use pks_db::engine::PksDb;
use tempfile::tempdir;

/// Memory instance (persist_dir=None) does not panic on save/load.
/// Covers the None branch of both save_vector_stores (Ok(())) and
/// load_vector_stores (return).
#[test]
fn save_vector_stores_none_persist_dir_no_panic() {
    // Arrange — open_memory has persist_dir = None
    let db = PksDb::open_memory().expect("open memory db failed");

    // Act + Assert — flush triggers save (None → Ok(())); drop triggers flush again.
    // No panic = None branch covered. Explicit flush makes the save path deterministic.
    db.flush()
        .expect("flush with None persist_dir should succeed");
}

/// load_vector_stores with a missing vectors/ dir returns early (no panic).
/// Covers load's `!vec_dir.exists() → return` branch.
#[test]
fn load_vector_stores_missing_vectors_dir_no_panic() {
    // Arrange — fresh dir, no vectors/ subdir
    let tmp = tempdir().expect("create tempdir failed");
    let path = tmp.path().join("vec_load_missing_db");
    let config = PksConfig::default();

    // Act — open calls load_vector_stores; vec_dir missing → early return
    let db = PksDb::open_with_config(&path, config).expect("open should succeed");

    // Assert — no panic; load's missing-dir branch covered
    drop(db);
}

/// load_vector_stores with persist_dir=None returns early (memory mode).
/// Covers load's None branch independently of save.
#[test]
fn load_vector_stores_none_persist_dir_no_panic() {
    // Arrange + Act — open_memory, load's None branch
    let db = PksDb::open_memory().expect("open memory db failed");

    // Assert — no panic
    drop(db);
}
