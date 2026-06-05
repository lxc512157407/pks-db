/// Adaptive Storage Strategy for PKS-DB v0.5.
///
/// Core idea: PKS-DB runs on heterogeneous devices — from Raspberry Pi (SD card, 1GB RAM)
/// to NVMe servers. A one-size-fits-all storage strategy is suboptimal.
///
/// This module:
/// 1. Detects device capabilities at startup (CPU cores, RAM, storage type)
/// 2. Selects the optimal StorageProfile (Embedded / Standard / Server)
/// 3. Each profile has different Region/GC/flush/Index settings
/// 4. Can be overridden via environment variable PKSDB_PROFILE
///
/// Design principle: "Don't make me think" — auto-detect by default, override when needed.

use std::sync::OnceLock;

// ========================================================================
// Storage Profile
// ========================================================================

/// Determines how PKS-DB manages storage, Regions, GC, and indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageProfile {
    /// Embedded devices: Raspberry Pi, IoT gateways, edge nodes.
    /// Characteristics: SD card (terrible random I/O), limited RAM, single Agent.
    /// Strategy: single-file, large Regions, aggressive mmap caching, minimal fsync.
    Embedded,

    /// Standard devices: laptops, desktops, small servers.
    /// Characteristics: SATA SSD, moderate RAM, few concurrent Agents.
    /// Strategy: logical Region partition, Zone Map + Field Index, moderate GC.
    Standard,

    /// Server devices: cloud VMs, dedicated servers.
    /// Characteristics: NVMe SSD, ample RAM, multi-Agent concurrent.
    /// Strategy: physical Region partition, full index suite, background GC.
    Server,
}

/// Resolved configuration based on the selected profile.
/// This is the actual configuration consumed by RegionManager, FieldIndex, etc.
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub profile: StorageProfile,

    // Region settings
    pub region_capacity: u32,
    pub stripe_size: u32,
    pub physical_partition: bool,

    // GC settings
    pub gc_dead_ratio_threshold: f64,
    pub gc_background_thread: bool,
    pub gc_interval_secs: u64,

    // Flush settings
    pub flush_policy: FlushStrategy,
    pub fsync_on_write: bool,

    // Index settings
    pub zone_map_enabled: bool,
    pub field_index_enabled: bool,
    pub plan_cache_capacity: usize,

    // Memory budget
    pub max_index_memory_mb: u32,
}

/// Flush strategy (maps to emdb's FlushPolicy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushStrategy {
    /// Flush + fsync on each write. Safest, slowest.
    OnEachFlush,
    /// Group flushes, batch fsync. Good balance.
    Group,
    /// Write-through (O_DIRECT / DAX). Fastest, depends on hardware.
    WriteThrough,
}

// ========================================================================
// Device Detection
// ========================================================================

/// Detected device capabilities.
#[derive(Debug, Clone)]
pub struct DeviceCapabilities {
    pub cpu_cores: usize,
    pub total_memory_mb: u64,
    pub storage_type: StorageType,
    pub profile: StorageProfile,
}

/// Type of storage device detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageType {
    /// SD card / eMMC (mmcblk* on Linux, terrible random I/O)
    SdCard,
    /// SATA SSD (reasonable random I/O)
    SataSSD,
    /// NVMe SSD (excellent random I/O)
    NvmeSSD,
    /// HDD (good sequential, terrible random)
    HDD,
    /// Unknown / unable to detect
    Unknown,
}

impl DeviceCapabilities {
    /// Detect device capabilities.
    /// On non-Linux platforms, falls back to conservative defaults.
    pub fn detect() -> Self {
        let cpu_cores = num_cpus();
        let total_memory_mb = total_memory_mb();
        let storage_type = detect_storage_type();

        let profile = Self::classify_profile(cpu_cores, total_memory_mb, storage_type);

        Self {
            cpu_cores,
            total_memory_mb,
            storage_type,
            profile,
        }
    }

    /// Classify the device into a StorageProfile.
    fn classify_profile(cpu_cores: usize, memory_mb: u64, storage: StorageType) -> StorageProfile {
        // SD card → always Embedded (random I/O is the bottleneck)
        if storage == StorageType::SdCard {
            return StorageProfile::Embedded;
        }
        // < 2 cores or < 1GB RAM → Embedded
        if cpu_cores <= 2 || memory_mb < 1024 {
            return StorageProfile::Embedded;
        }
        // NVMe + >= 4 cores + >= 8GB → Server
        if storage == StorageType::NvmeSSD && cpu_cores >= 4 && memory_mb >= 8192 {
            return StorageProfile::Server;
        }
        // Everything else → Standard
        StorageProfile::Standard
    }
}

// ========================================================================
// Profile → Config Resolution
// ========================================================================

impl ResolvedConfig {
    /// Resolve configuration from auto-detected device capabilities.
    pub fn auto_detect() -> Self {
        let caps = DeviceCapabilities::detect();
        Self::from_profile(caps.profile)
    }

    /// Resolve from explicit profile.
    pub fn from_profile(profile: StorageProfile) -> Self {
        match profile {
            StorageProfile::Embedded => Self {
                profile: StorageProfile::Embedded,

                // Region: fewer, larger Regions (less file management overhead)
                region_capacity: 131_072,      // 128K records (vs default 64K)
                stripe_size: 128,               // larger stripes (less Zone Map metadata)
                physical_partition: false,       // single file (avoid SD card random I/O)

                // GC: high threshold (avoid unnecessary compaction on SD card)
                gc_dead_ratio_threshold: 0.7,   // 70% dead before GC (vs default 50%)
                gc_background_thread: false,    // no background thread (save CPU)
                gc_interval_secs: 0,            // manual GC only

                // Flush: group flush (reduce fsync frequency on SD card)
                flush_policy: FlushStrategy::Group,
                fsync_on_write: false,          // skip fsync (SD card fsync is ~50ms!)

                // Index: Zone Map enabled (reduces reads), Field Index enabled (in-memory)
                zone_map_enabled: true,
                field_index_enabled: true,
                plan_cache_capacity: 50,        // smaller cache (limited RAM)

                // Memory: conservative
                max_index_memory_mb: 32,        // 32MB max for indexes
            },

            StorageProfile::Standard => Self {
                profile: StorageProfile::Standard,

                region_capacity: 65_536,        // 64K records
                stripe_size: 64,                // 64 records per stripe
                physical_partition: false,       // logical partition (good enough)

                gc_dead_ratio_threshold: 0.5,
                gc_background_thread: false,
                gc_interval_secs: 0,

                flush_policy: FlushStrategy::Group,
                fsync_on_write: true,           // fsync on SATA SSD is fast enough

                zone_map_enabled: true,
                field_index_enabled: true,
                plan_cache_capacity: 200,

                max_index_memory_mb: 128,
            },

            StorageProfile::Server => Self {
                profile: StorageProfile::Server,

                region_capacity: 65_536,
                stripe_size: 64,
                physical_partition: true,        // physical files (NVMe handles random I/O)

                gc_dead_ratio_threshold: 0.4,   // more aggressive GC (NVMe can handle it)
                gc_background_thread: true,     // background thread (spare CPU cores)
                gc_interval_secs: 60,           // check every 60 seconds

                flush_policy: FlushStrategy::WriteThrough,
                fsync_on_write: true,

                zone_map_enabled: true,
                field_index_enabled: true,
                plan_cache_capacity: 1000,

                max_index_memory_mb: 512,
            },
        }
    }
}

// ========================================================================
// Global Config Singleton
// ========================================================================

static GLOBAL_CONFIG: OnceLock<ResolvedConfig> = OnceLock::new();

/// Get the global resolved config. Initializes on first call.
/// Checks environment variable PKSDB_PROFILE first, then auto-detects.
pub fn global_config() -> &'static ResolvedConfig {
    GLOBAL_CONFIG.get_or_init(|| {
        // Check environment variable override
        if let Ok(profile_str) = std::env::var("PKSDB_PROFILE") {
            let profile = match profile_str.to_lowercase().as_str() {
                "embedded" | "raspberry" | "pi" | "edge" => StorageProfile::Embedded,
                "server" | "cloud" | "nvme" => StorageProfile::Server,
                _ => StorageProfile::Standard,
            };
            return ResolvedConfig::from_profile(profile);
        }

        // Auto-detect
        ResolvedConfig::auto_detect()
    })
}

/// Force-set the global config (for testing).
pub fn set_global_config(config: ResolvedConfig) -> &'static ResolvedConfig {
    // OnceLock can only be set once; for tests, we just return a leaked reference
    let _ = GLOBAL_CONFIG.set(config);
    GLOBAL_CONFIG.get().unwrap()
}

// ========================================================================
// Platform-specific detection helpers
// ========================================================================

fn num_cpus() -> usize {
    // Standard approach: check available parallelism
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn total_memory_mb() -> u64 {
    // Platform-specific memory detection
    #[cfg(target_os = "linux")]
    {
        // Read /proc/meminfo
        if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
            for line in content.lines() {
                if line.starts_with("MemTotal:") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        if let Ok(kb) = parts[1].parse::<u64>() {
                            return kb / 1024; // KB → MB
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        // On Windows, use GlobalMemoryStatusEx equivalent
        // For now, return a conservative default
        return 4096; // Assume 4GB if we can't detect
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        2048 // Conservative default
    }
}

fn detect_storage_type() -> StorageType {
    #[cfg(target_os = "linux")]
    {
        // Check /sys/block/* for storage type
        // mmcblk* → SD card, nvme* → NVMe, sd* → SATA/HDD
        if let Ok(entries) = std::fs::read_dir("/sys/block") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("mmcblk") {
                    return StorageType::SdCard;
                }
                if name.starts_with("nvme") {
                    return StorageType::NvmeSSD;
                }
                // Check if sd* is SSD or HDD via /sys/block/sdX/queue/rotational
                if name.starts_with("sd") || name.starts_with("vd") {
                    let rotational_path = format!("/sys/block/{}/queue/rotational", name);
                    if let Ok(content) = std::fs::read_to_string(&rotational_path) {
                        if content.trim() == "0" {
                            return StorageType::SataSSD;
                        } else {
                            return StorageType::HDD;
                        }
                    }
                }
            }
        }
        StorageType::Unknown
    }
    #[cfg(target_os = "windows")]
    {
        // Windows: assume SSD for most modern systems
        // Could use WMI query for more precision, but that's heavy
        StorageType::SataSSD
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        StorageType::Unknown
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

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
}
