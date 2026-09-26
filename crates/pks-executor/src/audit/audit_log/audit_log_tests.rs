use super::*;
#[cfg(test)]
static GLOBAL_AUDIT_MANAGER: once_cell::sync::Lazy<AuditLogManager> =
    once_cell::sync::Lazy::new(AuditLogManager::new);

/// 记录审计日志（测试兼容 shim，委托全局降级实例；生产用 executor.audit_manager）。
///
/// 降级模式无 storage，audit 仅打日志不落表。遗留测试若断言"查到记录"需改用真实 PksDb。
#[cfg(test)]
pub fn audit(agent_id: &str, input: AuditInput) {
    let _ = GLOBAL_AUDIT_MANAGER.audit(agent_id, input);
}

/// 查询审计日志（测试兼容 shim，降级模式下返回空 vec）。
#[cfg(test)]
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    GLOBAL_AUDIT_MANAGER.query_audit_log(limit, table_filter)
}

/// 审计日志总条数（测试兼容 shim，降级模式下返回 0）。
#[cfg(test)]
pub fn audit_log_count() -> usize {
    GLOBAL_AUDIT_MANAGER.audit_log_count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(dead_code)]
    fn make_entry(table: &str) -> AuditEntry {
        AuditEntry {
            timestamp: "2026-08-06T12:00:00.000Z".into(),
            agent_id: "a".into(),
            operation: "op".into(),
            table: table.into(),
            filters: Value::Null,
            result: "ok".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: None,
            new_value: None,
            prev_hash: None,
            record_type: "audit".into(),
        }
    }

    #[test]
    fn audit_entry_serde_roundtrip_preserves_all_fields() {
        let e = AuditEntry {
            timestamp: "2026-08-06T12:00:00.000Z".into(),
            agent_id: "agent-1".into(),
            operation: "insert".into(),
            table: "users".into(),
            filters: serde_json::json!({"id": {"$eq": 1}}),
            result: "success".into(),
            rows_affected: 3,
            trace_id: Some("trace-xyz".into()),
            ip: Some("10.0.0.1".into()),
            extend: Some(serde_json::json!({"session": "abc"})),
            old_value: None,
            new_value: None,
            prev_hash: None,
            record_type: "audit".into(),
        };
        let json = serde_json::to_string(&e).unwrap();
        let back: AuditEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent_id, "agent-1");
        assert_eq!(back.rows_affected, 3);
        assert_eq!(back.trace_id.as_deref(), Some("trace-xyz"));
        assert_eq!(back.extend.as_ref().unwrap()["session"], "abc");
    }

    #[test]
    fn audit_entry_extend_defaults_none_when_absent() {
        // 无 extend 字段的旧 JSON 仍能反序列化（向后兼容）
        let json = r#"{"timestamp":"t","agent_id":"a","operation":"op","table":"t","filters":null,"result":"ok","rows_affected":0}"#;
        let e: AuditEntry = serde_json::from_str(json).unwrap();
        assert!(e.extend.is_none());
    }

    #[test]
    fn degraded_manager_audit_does_not_panic() {
        let m = AuditLogManager::new();
        let filters = HashMap::new();
        // 降级模式：仅打日志，不应 panic
        m.audit(
            "test",
            AuditInput {
                operation: "insert",
                table: "users",
                filters: &filters,
                result: "success",
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        )
        .unwrap();
        // 降级模式查询返回空
        assert!(m.query_audit_log(10, None).is_empty());
        assert_eq!(m.audit_log_count(), 0);
    }

    #[test]
    fn make_timestamp_is_iso8601_utc() {
        let ts = make_timestamp();
        assert!(ts.ends_with('Z'));
        assert_eq!(ts.len(), "2026-08-06T12:00:00.000Z".len());
    }

    // ── retention GC 测试 ──────────────────────────────────────────────

    /// 测试辅助：创建内存 PaxBackend + 已 attach 的 AuditLogManager。
    pub(super) fn setup_manager_with_storage() -> (
        AuditLogManager,
        Arc<dyn StorageBackend>,
        Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
        Arc<crate::entity::RelationGraph>,
    ) {
        let storage: Arc<dyn StorageBackend> =
            Arc::new(crate::storage::pax_backend::PaxBackend::new());
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(crate::entity::RelationGraph::new());
        let mut mgr = AuditLogManager::new();
        mgr.attach_storage(Arc::clone(&storage), &entity_graph, &relation_graph)
            .expect("attach_storage");
        // 等 writer 线程把建表落表
        std::thread::sleep(Duration::from_millis(200));
        (mgr, storage, entity_graph, relation_graph)
    }

    /// 测试辅助：直接通过 storage 插入带指定 timestamp 的审计行（不经 audit()）。
    /// 使用正确的 SM3 链（逐条计算），模拟真实写入。
    pub(super) fn insert_audit_rows_with_ts(
        storage: &Arc<dyn StorageBackend>,
        timestamps: &[&str],
    ) -> Vec<i64> {
        let mut keys = Vec::new();
        let mut prev: [u8; 32] = [0u8; 32];
        for (i, ts) in timestamps.iter().enumerate() {
            let key = (i + 1) as i64;
            let mut entry = AuditEntry {
                timestamp: (*ts).to_string(),
                agent_id: "test".into(),
                operation: "insert".into(),
                table: "t".into(),
                filters: Value::Null,
                result: "success".into(),
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
                prev_hash: None,
                record_type: "audit".into(),
            };
            let hash = compute_entry_hash(&prev, &entry);
            entry.prev_hash = Some(bytes32_to_hex(&hash));
            prev = hash;
            let (k, values) = entry_to_row_values(AuditEntryWithKey { key, entry });
            storage
                .insert_many_binary(SYS_AUDIT_LOG, &[(k, values.as_slice())])
                .expect("insert audit row");
            keys.push(k);
        }
        keys
    }

    #[test]
    fn test_purge_archives_to_worm() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 插入 5 条超期记录（30 天前）+ 3 条新记录（未来）
        let old_ts = "2020-01-01T00:00:00.000Z";
        let new_ts = "2099-12-31T23:59:59.000Z";
        let timestamps: Vec<&str> = (0..5)
            .map(|_| old_ts)
            .chain((0..3).map(|_| new_ts))
            .collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0, // 字段新增于 soak P0-③；0=不限，等价旧语义
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_purge")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 5, "应清除 5 条超期记录");

        // 验证热表只剩 3 条
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 3, "热表应剩 3 条新记录");

        // 验证 WORM 文件有 5 条
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        let worm_files: Vec<_> = std::fs::read_dir(archive_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("audit_"))
            .collect();
        assert_eq!(worm_files.len(), 1, "应生成 1 个 WORM 文件");
        let content = std::fs::read_to_string(worm_files[0].path()).unwrap();
        let lines: Vec<&str> = content.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 5, "WORM 文件应有 5 条归档记录");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_verify_chain_survives_purge() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 10 条链式记录，全部超期
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = (0..10).map(|_| old_ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_verify")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 清除前链应完整
        assert!(mgr.verify_audit_chain().is_ok(), "清除前链应完整");

        // 清除全部 10 条（全超期）→ 热表为空
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 10);
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 0, "热表应空");

        // 空表 verify 应 Ok（无链可断）
        assert!(mgr.verify_audit_chain().is_ok(), "空表 verify 应 Ok");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_worm_preserves_original_chain() {
        let (_mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = vec![old_ts, old_ts, old_ts];
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_worm_chain")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let mut mgr = AuditLogManager::new();
        mgr.storage = Some(Arc::downgrade(&storage));
        mgr.head_hash = Arc::new(parking_lot::Mutex::new([0u8; 32]));
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 3);

        // 读 WORM 文件，验证 prev_hash 是原始链式值（非 zeros）
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        let worm_file: std::path::PathBuf = std::fs::read_dir(archive_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().starts_with("audit_"))
            .map(|e| e.path())
            .unwrap();
        let content = std::fs::read_to_string(&worm_file).unwrap();
        let entries: Vec<AuditEntry> = content
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // 第一条 prev_hash 应非 None 且非全零
        assert!(entries[0].prev_hash.is_some(), "WORM 第一条应有 prev_hash");
        let hex0 = entries[0].prev_hash.as_ref().unwrap();
        assert_ne!(hex0, &"0".repeat(64), "WORM 第一条 prev_hash 不应全零");
        // 第二条的 prev_hash 应存在（链式）
        assert!(
            entries[1].prev_hash.is_some(),
            "WORM 第二条也应有 prev_hash"
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_head_hash_recovery() {
        let archive_dir = std::env::temp_dir()
            .join("pks_audit_test_head_recovery")
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_dir_all(&archive_dir);

        let (mut mgr, storage, eg, rg) = setup_manager_with_storage();
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = vec![old_ts, old_ts, old_ts, old_ts, old_ts];
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: archive_dir.clone(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };

        mgr.attach_storage_with_retention(Arc::clone(&storage), &eg, &rg, Some(cfg.clone()))
            .expect("attach_with_retention");
        std::thread::sleep(Duration::from_millis(200));

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 5);
        let head_after_purge = *mgr.head_hash.lock();
        assert_ne!(head_after_purge, [0u8; 32], "purge 后 head_hash 应非零");

        // 模拟重启：drop 旧 manager，新建 manager，attach 时应从 .chain_head 恢复 head_hash
        drop(mgr);
        let mut mgr2 = AuditLogManager::new();
        mgr2.attach_storage_with_retention(Arc::clone(&storage), &eg, &rg, Some(cfg.clone()))
            .expect("restart attach");
        let head_recovered = *mgr2.head_hash.lock();
        assert_eq!(
            head_recovered, head_after_purge,
            "重启后 head_hash 应从 .chain_head 恢复"
        );

        let _ = std::fs::remove_dir_all(&archive_dir);
    }

    #[test]
    fn test_retention_zero_disables_gc() {
        let mgr = AuditLogManager::new();
        // retention_days=0 → retention_from_config 返回 None → 不启动 GC 线程
        let cfg = crate::config::AuditConfig::default();
        assert_eq!(cfg.retention_days, 0, "默认 retention_days 应为 0");
        assert!(AuditLogManager::retention_from_config(&cfg).is_none());
        assert!(mgr.gc_handle.is_none(), "retention_days=0 不应有 GC 线程");
    }

    /// plan45 S1 对照面：任一阈值 >0 → Some（WARN 只在双 0 分支，行为面
    /// 双向断言——max_entries 单独生效是 soak 双基线报告 §五 P0-③ 语义）。
    #[test]
    fn test_retention_any_threshold_enables_gc() {
        let mut cfg = crate::config::AuditConfig::default();
        cfg.max_entries = 5000;
        assert!(AuditLogManager::retention_from_config(&cfg).is_some());
        let mut cfg2 = crate::config::AuditConfig::default();
        cfg2.retention_days = 7;
        assert!(AuditLogManager::retention_from_config(&cfg2).is_some());
    }

    #[test]
    fn test_no_expired_records_noop() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 全部新记录（未来时间戳）→ 不超期
        let new_ts = "2099-12-31T23:59:59.000Z";
        let timestamps: Vec<&str> = (0..5).map(|_| new_ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_noop")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 0, "无超期记录应返回 0");

        // 无 WORM 文件生成
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        assert!(
            !archive_dir.exists() || std::fs::read_dir(archive_dir).unwrap().count() == 0,
            "无超期记录不应生成 WORM 文件"
        );

        // 热表记录数不变
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 5, "热表记录不应减少");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    /// 2026-09-05 soak v9 优化：验证高低水位滞回逻辑
    /// - 触发线 = max_entries × gc_trigger_ratio (0.8 × 3000 = 2400)
    /// - 低水位 = max_entries × gc_low_watermark_ratio (0.5 × 3000 = 1500)
    /// 插入 2500 条（超过触发线），验证 purge 后条数降到 ~1500
    #[test]
    fn test_gc_watermark_hysteresis() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let cfg = RetentionConfig {
            retention_days: 0, // 不按天删，只按量删
            max_entries: 3000,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_watermark")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 插入 2500 条（超过触发线 2400）
        let ts = "2099-12-31T23:59:59.999Z";
        let timestamps: Vec<&str> = (0..2500).map(|_| ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(200));

        // purge 前应该有 2500 条
        let before = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(before.len(), 2500, "purge 前应有 2500 条");

        // 手动触发 purge（模拟 GC 线程调用）
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        // 触发线 2400，超出部分 2500-1500=1000 条应被删除
        assert_eq!(purged, 1000, "应删除 1000 条（删到低水位 1500）");

        // purge 后应剩约 1500 条
        let after = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert!(
            after.len() <= 1550 && after.len() >= 1450,
            "purge 后应在 1450~1550 区间（低水位 1500 附近），实际 {}",
            after.len()
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    /// 验证 gc_trigger_ratio=1.0 时 purge 行为（直接调用 purge_expired_now，
    /// 不走 GC 线程触发逻辑——测试的是 purge 本身用低水位做目标）。
    /// max_entries=1000, low_watermark=0.5 → 目标=500，插入 900 条应删 400。
    #[test]
    fn test_gc_trigger_ratio_disabled() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let cfg = RetentionConfig {
            retention_days: 0,
            max_entries: 1000,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_trigger_off")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 1.0, // 关闭提前触发（GC 线程层面）
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 插入 900 条（max_entries=1000，低水位目标=500）
        let ts = "2099-12-31T23:59:59.999Z";
        let timestamps: Vec<&str> = (0..900).map(|_| ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(200));

        // purge 用低水位做目标：900 - 500 = 400 条应被删除
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 400, "900 条删到低水位 500，应删 400 条");

        let after = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert!(
            after.len() <= 550 && after.len() >= 450,
            "purge 后应在 450~550 区间（低水位 500 附近），实际 {}",
            after.len()
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }
}

// plan41.1 P0 批次I：record_access/config_change/query/count/verify 经真实 writer 全链路
#[cfg(test)]
#[path = "../audit_log_cov_tests.rs"]
mod audit_log_cov_tests;

