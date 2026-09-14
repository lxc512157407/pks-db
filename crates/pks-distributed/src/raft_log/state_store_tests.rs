//! raft_log/state_store.rs 补测（15%→）：任期/投票持久化往返 + 分片文件命名

mod raft_state_store_tests {
    use crate::distributed::raft_log::RaftStateStore;
    use crate::distributed::shard_router::ShardId;
    use crate::distributed::types::NodeId;

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = RaftStateStore::open(dir.path()).unwrap();
        // 初始：新文件 load 出 (0, None)（文件缺失时的默认语义）
        let (term, voted) = store.load().unwrap();
        assert_eq!(term, 0);
        assert!(voted.is_none());

        store.save(5, Some(NodeId::new(2))).unwrap();
        let (term, voted) = store.load().unwrap();
        assert_eq!(term, 5);
        assert_eq!(voted, Some(NodeId::new(2)));

        // 覆盖写：任期推进 + 投票转移
        store.save(6, Some(NodeId::new(3))).unwrap();
        let (term, voted) = store.load().unwrap();
        assert_eq!((term, voted), (6, Some(NodeId::new(3))));

        // 任期可回退持久化（load 不做校验——调用方 Raft 协议负责）
        store.save(2, None).unwrap();
        assert_eq!(store.load().unwrap(), (2, None));
    }

    /// 分片命名：shard 0 → raft_state.dat；shard 7 → raft_state_7.dat
    #[test]
    fn shard_file_naming() {
        let dir = tempfile::tempdir().unwrap();
        let s0 = RaftStateStore::open_for_shard(dir.path(), ShardId::new(0)).unwrap();
        s0.save(1, None).unwrap();
        assert!(dir.path().join("raft_state.dat").exists());

        let s7 = RaftStateStore::open_for_shard(dir.path(), ShardId::new(7)).unwrap();
        s7.save(9, Some(NodeId::new(1))).unwrap();
        assert!(dir.path().join("raft_state_7.dat").exists());
        // 两分片状态互不干扰
        assert_eq!(s0.load().unwrap().0, 1);
        assert_eq!(s7.load().unwrap().0, 9);
    }

    /// 崩溃恢复语义：save 后重新 open 同一文件可读回（重启模拟）
    #[test]
    fn reopen_recovers_state() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = RaftStateStore::open(dir.path()).unwrap();
            s.save(42, Some(NodeId::new(99))).unwrap();
        }
        let s2 = RaftStateStore::open(dir.path()).unwrap();
        assert_eq!(s2.load().unwrap(), (42, Some(NodeId::new(99))));
    }
}
