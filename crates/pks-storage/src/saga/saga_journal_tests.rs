//! saga/executor.rs 补测：journal 落盘/完成标记/恢复

mod saga_journal_tests {
    use crate::saga::executor::SagaExecutor;
    use crate::saga::SagaJournalEntry;
    use std::path::Path;

    fn entry(saga_id: &str, idx: usize, ok: bool) -> SagaJournalEntry {
        SagaJournalEntry {
            saga_id: saga_id.into(),
            step_name: format!("step_{}", idx),
            step_index: idx,
            success: ok,
            timestamp: 1000 + idx as u64,
        }
    }

    #[test]
    fn journal_write_complete_recover() {
        let dir = tempfile::tempdir().unwrap();
        let jp = dir.path().join("saga.journal");

        // 写 2 条（一成功一失败）
        SagaExecutor::write_journal_entry(&jp, &entry("s1", 0, true)).unwrap();
        SagaExecutor::write_journal_entry(&jp, &entry("s1", 1, false)).unwrap();

        // 未完成 → recover 出 2 条
        let incomplete = SagaExecutor::recover_incomplete(&jp).unwrap();
        assert_eq!(incomplete.len(), 2, "未 mark complete 应全量恢复");
        assert_eq!(incomplete[0].saga_id, "s1");
        assert!(!incomplete[1].success);

        // 标记完成 → recover 空
        SagaExecutor::mark_saga_complete(&jp, "s1").unwrap();
        let after = SagaExecutor::recover_incomplete(&jp).unwrap();
        assert!(after.is_empty(), "完成后无未决 saga");
    }

    #[test]
    fn recover_missing_file_empty() {
        let dir = tempfile::tempdir().unwrap();
        let jp = dir.path().join("ghost.journal");
        let r = SagaExecutor::recover_incomplete(&jp).unwrap();
        assert!(r.is_empty(), "无 journal 文件应空恢复");
    }

    /// 多 saga 并存：只标记一个，另一个仍恢复
    #[test]
    fn multi_saga_partial_complete() {
        let dir = tempfile::tempdir().unwrap();
        let jp = dir.path().join("multi.journal");
        SagaExecutor::write_journal_entry(&jp, &entry("a", 0, true)).unwrap();
        SagaExecutor::write_journal_entry(&jp, &entry("b", 0, true)).unwrap();
        SagaExecutor::mark_saga_complete(&jp, "a").unwrap();
        let left = SagaExecutor::recover_incomplete(&jp).unwrap();
        assert_eq!(left.len(), 1, "只完成 a，b 仍待恢复");
        assert_eq!(left[0].saga_id, "b");
        let _ = Path::new(".");
    }

    // ─── 深靶补测（mutation 前置）：撕裂帧容错 + 构造器 + 并发原子性 ───

    /// 撕裂长度前缀（崩溃发生在写 4B 前缀中途）→ StorageError 显式暴露，
    /// 恢复期不得静默截断（部分恢复会让 pending saga 判定失真）。
    #[test]
    fn torn_length_prefix_err() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let jp = dir.path().join("torn_prefix.journal");
        SagaExecutor::write_journal_entry(&jp, &entry("s", 0, true)).unwrap();
        // 追加 2 字节残缺前缀
        let mut f = std::fs::OpenOptions::new().append(true).open(&jp).unwrap();
        f.write_all(&[0x11, 0x22]).unwrap();
        drop(f);

        let err = SagaExecutor::recover_incomplete(&jp).unwrap_err();
        match err {
            pks_common::error::PksError::StorageError(msg) => {
                assert!(msg.contains("torn length prefix"), "实际: {msg}");
            }
            other => panic!("应 StorageError，实际 {other:?}"),
        }
    }

    /// 撕裂记录体（前缀完整、体不完整）→ StorageError "truncated mid-record"。
    #[test]
    fn torn_mid_record_err() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let jp = dir.path().join("torn_body.journal");
        SagaExecutor::write_journal_entry(&jp, &entry("s", 0, true)).unwrap();
        let mut f = std::fs::OpenOptions::new().append(true).open(&jp).unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&[0xAA; 5]).unwrap(); // 声明 16 字节只到 5 字节
        drop(f);

        let err = SagaExecutor::recover_incomplete(&jp).unwrap_err();
        match err {
            pks_common::error::PksError::StorageError(msg) => {
                assert!(msg.contains("truncated mid-record"), "实际: {msg}");
            }
            other => panic!("应 StorageError，实际 {other:?}"),
        }
    }

    /// success 构造器：total/completed 按成功条数，无失败无补偿。
    #[test]
    fn success_constructor_shape() {
        use crate::saga::executor::SagaExecutor;
        use crate::saga::types::SagaStepResult;
        let results = vec![
            SagaStepResult { name: "a".into(), success: true, error: None, rows_affected: 1 },
            SagaStepResult { name: "b".into(), success: false, error: Some("boom".into()), rows_affected: 0 },
            SagaStepResult { name: "c".into(), success: true, error: None, rows_affected: 2 },
        ];
        let r = SagaExecutor::success(results);
        assert_eq!(r.total_steps, 3);
        assert_eq!(r.completed_steps, 2, "completed 只数成功条");
        assert!(r.failed_step.is_none());
        assert!(r.error.is_none());
        assert!(!r.compensated);
    }

    /// failure_with_compensation：failed_step/error 置位、compensated 随补偿非空、
    /// total_steps = 原步数 + 补偿步数。
    #[test]
    fn failure_with_compensation_shape() {
        use crate::saga::executor::SagaExecutor;
        use crate::saga::types::SagaStepResult;
        let mk = |name: &str, ok: bool| SagaStepResult {
            name: name.into(),
            success: ok,
            error: None,
            rows_affected: 0,
        };
        let steps = vec![mk("s1", true), mk("s2", false)];
        let comps = vec![mk("undo_s1", true)];
        let r = SagaExecutor::failure_with_compensation(
            steps, "s2".into(), "downstream err".into(), comps,
        );
        assert_eq!(r.total_steps, 3, "原 2 步 + 1 补偿");
        assert_eq!(r.completed_steps, 1, "只数原始成功步");
        assert_eq!(r.failed_step.as_deref(), Some("s2"));
        assert_eq!(r.error.as_deref(), Some("downstream err"));
        assert!(r.compensated);

        // 零补偿：compensated=false
        let steps = vec![mk("s1", false)];
        let r = SagaExecutor::failure_with_compensation(
            steps, "s1".into(), "e".into(), vec![],
        );
        assert!(!r.compensated);
        assert_eq!(r.total_steps, 1);
    }

    /// 🔴-18.123 回归锁：并发 append 帧原子性——per-path 互斥下多线程交错写
    /// 不得产生撕裂帧（恢复期全部条目完整可解析）。
    #[test]
    fn concurrent_append_frames_atomic() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let jp = Arc::new(dir.path().join("conc.journal"));

        let handles: Vec<_> = (0..4)
            .map(|t| {
                let jp = jp.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        let e = SagaJournalEntry {
                            saga_id: format!("saga-t{t}"),
                            step_name: format!("step_{i}"),
                            step_index: i,
                            success: true,
                            timestamp: (t * 1000 + i) as u64,
                        };
                        SagaExecutor::write_journal_entry(&jp, &e)
                            .unwrap_or_else(|e| panic!("t{t}-i{i}: {e:?}"));
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let all = SagaExecutor::recover_incomplete(&jp).unwrap();
        assert_eq!(all.len(), 100, "4 线程 × 25 条全部完整（无撕裂丢帧）");
        for t in 0..4 {
            let n = all.iter().filter(|e| e.saga_id == format!("saga-t{t}")).count();
            assert_eq!(n, 25, "t{t} 条目数守恒");
        }
    }
}
