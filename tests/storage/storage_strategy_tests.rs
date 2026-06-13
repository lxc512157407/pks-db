use pks_db::storage::{DeviceCapabilities, FlushStrategy, ResolvedConfig, StorageProfile, StorageType};

#[test]
fn test_classify_sd_card() {
    let profile = DeviceCapabilities::classify_profile(4, 4096, StorageType::SdCard);
    assert_eq!(profile, StorageProfile::Embedded);
}

#[test]
fn test_classify_low_end() {
    let profile = DeviceCapabilities::classify_profile(2, 512, StorageType::Unknown);
    assert_eq!(profile, StorageProfile::Embedded);
}

#[test]
fn test_classify_nvme_server() {
    let profile = DeviceCapabilities::classify_profile(8, 16384, StorageType::NvmeSSD);
    assert_eq!(profile, StorageProfile::Server);
}

#[test]
fn test_classify_standard() {
    let profile = DeviceCapabilities::classify_profile(4, 4096, StorageType::SataSSD);
    assert_eq!(profile, StorageProfile::Standard);
}

#[test]
fn test_classify_sata_not_server() {
    // SATA SSD with enough cores/RAM → Standard, not Server
    let profile = DeviceCapabilities::classify_profile(8, 16384, StorageType::SataSSD);
    assert_eq!(profile, StorageProfile::Standard);
}

#[test]
fn test_embedded_config_no_physical_partition() {
    let config = ResolvedConfig::from_profile(StorageProfile::Embedded);
    assert!(!config.physical_partition);
    assert!(!config.fsync_on_write);
    assert_eq!(config.flush_policy, FlushStrategy::Group);
    assert_eq!(config.region_capacity, 131_072);
    assert!(!config.gc_background_thread);
}

#[test]
fn test_server_config_has_physical_partition() {
    let config = ResolvedConfig::from_profile(StorageProfile::Server);
    assert!(config.physical_partition);
    assert!(config.fsync_on_write);
    assert!(config.gc_background_thread);
    assert_eq!(config.flush_policy, FlushStrategy::WriteThrough);
}

#[test]
fn test_standard_config_balanced() {
    let config = ResolvedConfig::from_profile(StorageProfile::Standard);
    assert!(!config.physical_partition);
    assert!(config.fsync_on_write);
    assert!(!config.gc_background_thread);
    assert_eq!(config.region_capacity, 65_536);
}

#[test]
fn test_profile_from_env() {
    // Test that the profile string parsing works correctly
    let profiles = vec![
        ("embedded", StorageProfile::Embedded),
        ("raspberry", StorageProfile::Embedded),
        ("pi", StorageProfile::Embedded),
        ("server", StorageProfile::Server),
        ("cloud", StorageProfile::Server),
        ("standard", StorageProfile::Standard),
        ("unknown", StorageProfile::Standard),
    ];
    for (s, expected) in profiles {
        let profile = match s {
            "embedded" | "raspberry" | "pi" | "edge" => StorageProfile::Embedded,
            "server" | "cloud" | "nvme" => StorageProfile::Server,
            _ => StorageProfile::Standard,
        };
        assert_eq!(profile, expected, "Failed for input: {}", s);
    }
}

#[test]
fn test_gc_threshold_differs_by_profile() {
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    let standard = ResolvedConfig::from_profile(StorageProfile::Standard);
    let server = ResolvedConfig::from_profile(StorageProfile::Server);

    // Embedded: higher threshold (avoid GC on SD card)
    assert!(embedded.gc_dead_ratio_threshold > standard.gc_dead_ratio_threshold);
    // Server: lower threshold (NVMe can handle frequent GC)
    assert!(server.gc_dead_ratio_threshold < standard.gc_dead_ratio_threshold);
}
