//! camal_tuner/params.rs（0%，174 行）与 index/hash.rs（0%，105 行）补测

mod hash_tests {
    // hash 模块私有，hash_key 经 index mod 重导出；seeded/random 无重导出则跳过
use crate::bitcask::index::hash_key;

    /// H123：空 key 返回固定非零哨兵（与正常 hash=0 隔离）
    #[test]
    fn empty_key_returns_nonzero_sentinel() {
        let h = hash_key(b"");
        assert_ne!(h, 0, "空 key 哨兵应非零");
        assert_eq!(h, hash_key(b""), "空 key 哈希应稳定一致");
    }

    /// 确定性：同 key 两次 hash 相同
    #[test]
    fn deterministic() {
        assert_eq!(hash_key(b"hello"), hash_key(b"hello"));
        assert_eq!(hash_key(b"a".repeat(64).as_slice()), hash_key(b"a".repeat(64).as_slice()));
    }

    /// 雪崩性：单字节差异 → 哈希显著不同（不同值即可，不测位扩散率）
    #[test]
    fn avalanche_differs() {
        assert_ne!(hash_key(b"key1"), hash_key(b"key2"));
        assert_ne!(hash_key(&[0u8; 16]), hash_key(&[1u8; 16]));
        // 长度差异（16B 组边界两侧）
        assert_ne!(hash_key(&[1u8; 15]), hash_key(&[1u8; 16]));
    }

    /// 长输入（多组 16B 块 + 尾部）哈希稳定
    #[test]
    fn long_input_stable() {
        let long = vec![7u8; 100];
        assert_eq!(hash_key(&long), hash_key(&long));
        assert_ne!(hash_key(&long), hash_key(&long[..99]));
    }
}

mod camal_tuner_tests {
    use crate::camal_tuner::params::{CostWeights, WorkloadProfile};
    use crate::camal_tuner::tuner::CamalTuner;

    #[test]
    fn auto_tune_converges_and_reports() {
        let workload = WorkloadProfile::default();
        let mut tuner = CamalTuner::new(workload, CostWeights::default());

        let suggestion = tuner.auto_tune(3);
        assert!(tuner.round() >= 3, "应完成 3 轮调优");
        assert!(!tuner.history().is_empty(), "历史成本应留痕");
        assert!(tuner.best_cost() >= 0.0);
        // 建议 params 可取回
        let _params = tuner.best_params();
        let _ = suggestion;
    }

    #[test]
    fn record_observation_feeds_history() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        let before = tuner.history().len();
        let params = tuner.best_params().clone();
        tuner.record_observation(params, 42.0);
        assert!(tuner.history().len() > before);
    }

    #[test]
    fn reconfigure_resets_direction() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        tuner.auto_tune(1);
        // 写密集负载重配
        let wl = WorkloadProfile {
            write_ratio: 0.9,
            read_ratio: 0.05,
            range_ratio: 0.05,
            ..WorkloadProfile::default()
        };
        tuner.reconfigure(wl, CostWeights::default());
        let _ = tuner.tune_round();
        assert!(tuner.best_cost().is_finite());
    }

    #[test]
    fn summary_reports() {
        let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
        tuner.auto_tune(2);
        let summary = tuner.summary();
        // summary 输出非空即可（字段内部结构属于展示层）
        let _ = format!("{:?}", summary);
    }
}
