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
}
