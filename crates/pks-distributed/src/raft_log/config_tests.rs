//! raft_log/config 预设补测（mod.rs 23%）

mod config_tests {
    use crate::raft_log::RaftLogConfig;
    use std::time::Duration;

    /// Default：对齐 eMMC 4KB 擦除块的保守默认
    #[test]
    fn default_values() {
        let c = RaftLogConfig::default();
        assert_eq!(c.max_batch_size, 64);
        assert_eq!(c.max_batch_wait, Duration::from_millis(1));
        assert_eq!(c.flush_bytes_threshold, 4096);
        assert_eq!(c.buffer_capacity, 64 * 1024);
    }

    /// high_throughput：更大攒批/缓冲（批量导入）
    #[test]
    fn high_throughput_directional() {
        let h = RaftLogConfig::high_throughput();
        let d = RaftLogConfig::default();
        assert!(h.max_batch_size > d.max_batch_size);
        assert!(h.buffer_capacity > d.buffer_capacity);
        assert!(h.flush_bytes_threshold > d.flush_bytes_threshold);
    }

    /// low_latency：逐条 fsync（max_batch_size=1）
    #[test]
    fn low_latency_single_entry() {
        let l = RaftLogConfig::low_latency();
        assert_eq!(l.max_batch_size, 1);
        assert_eq!(l.flush_bytes_threshold, 0, "不按字节触发");
        assert!(l.max_batch_wait <= Duration::from_millis(1));
    }

    /// embedded_emmc：4KB 对齐 + 100ms 短超时
    #[test]
    fn embedded_emmc_profile() {
        let e = RaftLogConfig::embedded_emmc();
        assert_eq!(e.flush_bytes_threshold, 4096);
        assert_eq!(e.max_batch_wait, Duration::from_millis(100));
        assert_eq!(e.buffer_capacity, 16 * 1024);
    }

    /// Debug 可打印（dashboard 调优展示）
    #[test]
    fn debug_printable() {
        let c = RaftLogConfig::default();
        assert!(format!("{:?}", c).contains("max_batch_size"));
    }
}
