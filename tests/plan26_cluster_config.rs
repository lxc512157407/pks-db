//! Plan 26 阶段 3.3：cluster 段热切换分类（A/B/C）集成测试。
//!
//! 前置核验结论（2026-08-22）：
//! - Raft 存储层成员无运行时变更 API（无 add_learner/change_membership），
//!   ClusterConfig.nodes 在 build 时固化 → 拓扑/身份/复制因子/mode = C 类拒绝。
//! - cdc_enabled / compute_local_cache 是 builder 期注入物 → C 类拒绝。
//! - auto_split / auto_scale / auto_split_threshold 是 DistributedRuntime
//!   原子读侧开关 → A 类热调（需 distributed feature + 集群已构建）。
//!
//! 独立测试目标（--test plan26_cluster_config）：只编译本文件 + lib，
//! 避免 --lib 全量测试二进制的机器压力（铁律）。

use pks_db::config::PksConfig;
use pks_db::engine::PksDb;

// =========================================================================
// C 类：拓扑/身份/构建期注入物 —— 热改明确拒绝（假热切换清零）
// =========================================================================

/// 改 cluster.enabled：class-C 拒绝 + 快照回退旧值。
/// （enabled 翻转等价单机↔分布式切换，存储路径完全不同）
#[test]
fn cluster_enabled_flip_rejected_as_class_c() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = db.config().as_ref().clone();
    config.cluster.enabled = true; // 默认 false（单机模式）

    let report = db.update_config(config).expect("hot-swap itself succeeds");

    assert!(
        report.applied.is_empty(),
        "cluster.enabled is class-C, must not enter applied: {:?}",
        report.applied
    );
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].field, "cluster.enabled");
    assert!(report.failed[0].error.contains("class-C"));
    assert!(report.failed[0].error.contains("restart"));
    // 拒绝后回退：快照保留旧值
    let exported = db.export_config().expect("export");
    assert!(!exported.cluster.enabled, "rejected flip must revert");
}

/// 改 nodes（加一个节点条目）：class-C 拒绝（无运行时 Raft 成员变更）。
#[test]
fn cluster_nodes_change_rejected_as_class_c() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = db.config().as_ref().clone();
    config.cluster.nodes = vec![pks_db::config::NodeConfigEntry {
        id: 2,
        rpc_addr: "127.0.0.1:8002".to_string(),
        rack_id: None,
    }];

    let report = db.update_config(config).expect("hot-swap itself succeeds");

    assert!(report.applied.is_empty());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(
        report.failed[0].field, "cluster.nodes/local_id/replication_factor/mode"
    );
    let exported = db.export_config().expect("export");
    assert!(
        exported.cluster.nodes.is_empty(),
        "rejected topology must revert"
    );
}

/// 改 replication_factor + mode：同组 class-C 拒绝，两者都回退。
#[test]
fn cluster_replication_factor_and_mode_rejected() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = db.config().as_ref().clone();
    config.cluster.replication_factor = 3;
    config.cluster.mode = pks_db::config::ClusterMode::Disaggregated;

    let report = db.update_config(config).expect("hot-swap itself succeeds");

    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].error.contains("membership"));
    let exported = db.export_config().expect("export");
    assert_eq!(exported.cluster.replication_factor, 1);
    assert_eq!(
        exported.cluster.mode,
        pks_db::config::ClusterMode::Coupled,
        "rejected mode must revert"
    );
}

/// 改 cdc_enabled / compute_local_cache（构建期注入物）：class-C 拒绝 + 回退。
#[test]
fn cluster_builder_injected_flags_rejected() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = db.config().as_ref().clone();
    config.cluster.cdc_enabled = true;
    config.cluster.compute_local_cache = true;

    let report = db.update_config(config).expect("hot-swap itself succeeds");

    assert_eq!(report.failed.len(), 1);
    assert_eq!(
        report.failed[0].field,
        "cluster.cdc_enabled/compute_local_cache"
    );
    let exported = db.export_config().expect("export");
    assert!(!exported.cluster.cdc_enabled);
    assert!(!exported.cluster.compute_local_cache);
}

// =========================================================================
// A 类：auto_split / auto_scale / threshold —— 读侧原子开关
// （单机模式下 distributed runtime 未构建 → 走"写快照不报错"路径：
//   字段既不进 applied 也不进 failed——与无分布式集群的运行事实一致，
//   值仍写入快照，重启后由 builder 读取。）
// =========================================================================

/// 单机模式改 auto_split：不拒绝（非 C 类字段），也不进 applied（无 runtime 可调）。
#[test]
fn cluster_auto_split_standalone_writes_snapshot_without_failure() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = db.config().as_ref().clone();
    config.cluster.auto_split = true;
    config.cluster.auto_split_threshold = 50_000;

    let report = db.update_config(config).expect("hot-swap succeeds");

    // 不属于 C 类拒绝组（enabled/nodes/rf/mode/cdc/cache）→ failed 为空
    for f in &report.failed {
        assert!(
            !f.field.starts_with("cluster.auto"),
            "auto_* must not be class-C rejected: {f:?}"
        );
    }
    // 单机无 DistributedRuntime → 不进 applied（诚实：无运行时对象可调）
    // （distributed feature 编译且集群构建时才进 applied）
    // 快照仍记录新值，重启后 builder 读取生效。
    let exported = db.export_config().expect("export");
    assert!(exported.cluster.auto_split);
    assert_eq!(exported.cluster.auto_split_threshold, 50_000);
}

// =========================================================================
// distributed feature 面：A 类真接线（set_auto_split / threshold 原子热调）
// =========================================================================

#[cfg(feature = "distributed")]
mod distributed_tests {
    use super::*;

    /// distributed feature + 单机 db（未配集群）→ self.distributed 为 None，
    /// auto_split 不进 applied 不进 failed（同上，快照生效路径）。
    /// 真正的 applied 断言需要多进程集群，超出集成测试边界；
    /// 这里验证 threshold=0 的 validate 前置拦截。
    #[test]
    fn cluster_auto_split_threshold_zero_rejected_by_validate() {
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.cluster.auto_split_threshold = 0;

        // validate() 前置拦截：非法值整体 Err（与 rls_mode/bm25.b 同款）
        let result = db.update_config(config);
        assert!(result.is_err(), "threshold=0 must be rejected by validate()");
    }
}
