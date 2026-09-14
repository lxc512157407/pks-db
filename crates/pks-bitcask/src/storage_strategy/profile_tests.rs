//! storage_strategy/profile.rs 补测（基线 34%）
//! StorageProfile/ResolvedConfig/DeviceCapabilities/FlushStrategy 全类型 +
//! auto_detect/from_profile/global_config 往返。

mod profile_tests {
    use crate::storage_strategy::profile::{
        global_config, DeviceCapabilities, FlushStrategy, ResolvedConfig, StorageProfile,
        StorageType,
    };

    #[test]
    fn device_detect_sane() {
        let caps = DeviceCapabilities::detect();
        assert!(caps.cpu_cores > 0);
        assert!(caps.total_memory_mb > 0);
    }

    /// classify_profile：2 核/2GB → Embedded；8 核/16GB → Standard；32 核/64GB → Server
    #[test]
    fn classify_profile_tiers() {
        use crate::storage_strategy::profile::StorageType;
        let e = DeviceCapabilities::classify_profile(2, 2048, StorageType::SdCard);
        assert_eq!(e, StorageProfile::Embedded);
        let s = DeviceCapabilities::classify_profile(8, 16 * 1024, StorageType::SataSSD);
        assert_eq!(s, StorageProfile::Standard);
        let srv = DeviceCapabilities::classify_profile(32, 64 * 1024, StorageType::NvmeSSD);
        assert_eq!(srv, StorageProfile::Server);
    }

    /// from_profile：三档配置的方向性验证（Server 不比 Embedded 更保守）
    #[test]
    fn from_profile_directional() {
        let emb = ResolvedConfig::from_profile(StorageProfile::Embedded);
        let srv = ResolvedConfig::from_profile(StorageProfile::Server);
        assert_eq!(emb.profile, StorageProfile::Embedded);
        assert_eq!(srv.profile, StorageProfile::Server);
        // Server 的 plan cache 不小于 Embedded（资源更多的方向性）
        assert!(srv.plan_cache_capacity >= emb.plan_cache_capacity);
    }

    /// auto_detect 与 detect 一致
    #[test]
    fn auto_detect_matches() {
        let a = ResolvedConfig::auto_detect();
        let caps = DeviceCapabilities::detect();
        assert_eq!(a.profile, caps.profile);
    }

    /// global_config 单例 get 侧：返回合法配置（profile 三选一）
    /// set_global_config 含 expect（重复初始化 panic），全局状态与全量跑中
    /// 其他测试的初始化顺序耦合——set 侧不在此测试（避免跨测试污染）。
    #[test]
    fn global_config_returns_valid() {
        let g = global_config();
        assert!(
            matches!(
                g.profile,
                StorageProfile::Embedded | StorageProfile::Standard | StorageProfile::Server
            ),
            "全局配置 profile 应为三档之一"
        );
        assert!(g.region_capacity > 0);
        assert!(g.gc_dead_ratio_threshold > 0.0 && g.gc_dead_ratio_threshold < 1.0);
    }

    #[test]
    fn flush_strategy_variants() {
        // 三种刷盘策略可构造且 PartialEq
        assert_eq!(FlushStrategy::OnEachFlush, FlushStrategy::OnEachFlush);
        assert_ne!(FlushStrategy::Group, FlushStrategy::WriteThrough);
    }

    #[test]
    fn storage_type_variants() {
        // 五种设备类型全构造（Copy 语义验证）
        let types = [
            StorageType::SdCard,
            StorageType::SataSSD,
            StorageType::NvmeSSD,
            StorageType::HDD,
            StorageType::Unknown,
        ];
        let copied = types;
        assert_eq!(types[0], copied[0]);
        assert_eq!(types.len(), 5);
    }
}
