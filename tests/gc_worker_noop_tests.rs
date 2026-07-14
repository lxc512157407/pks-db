//! gc_worker::NoopGcWorker 集成测试
//! 覆盖 storage/gc_worker/noop.rs：start/shutdown 无副作用、可重复调用。

use pks_db::storage::gc_worker::NoopGcWorker;

#[test]
fn noop_gc_worker_start_shutdown_is_side_effect_free() {
    // Arrange & Act
    let w = NoopGcWorker::start();
    w.shutdown();

    // Assert：可重复调用，不 panic
    let w2 = NoopGcWorker::start();
    w2.shutdown();
}
