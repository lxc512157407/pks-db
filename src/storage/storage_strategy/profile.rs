//! 存储策略配置定义与设备检测
//!
//! 包含 StorageProfile、ResolvedConfig、FlushStrategy、
//! DeviceCapabilities、StorageType 等类型定义。

use std::sync::OnceLock;

/// 确定存储管理策略的枚举
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageProfile {
    /// 嵌入式设备：树莓派、IoT 网关、边缘节点
    Embedded,
    /// 标准设备：笔记本、台式机、小型服务器
    Standard,
    /// 服务器设备：云虚拟机、专用服务器
    Server,
}

/// 基于所选配置文件的已解析配置
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub profile: StorageProfile,
    pub region_capacity: u32,
    pub stripe_size: u32,
    pub physical_partition: bool,
    pub gc_dead_ratio_threshold: f64,
    pub gc_background_thread: bool,
    pub gc_interval_secs: u64,
    pub flush_policy: FlushStrategy,
    pub fsync_on_write: bool,
    pub zone_map_enabled: bool,
    pub field_index_enabled: bool,
    pub plan_cache_capacity: usize,
    pub max_index_memory_mb: u32,
}

/// 刷盘策略
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushStrategy {
    OnEachFlush,
    Group,
    WriteThrough,
}

/// 检测到的设备能力
#[derive(Debug, Clone)]
pub struct DeviceCapabilities {
    pub cpu_cores: usize,
    pub total_memory_mb: u64,
    pub storage_type: StorageType,
    pub profile: StorageProfile,
}

/// 存储设备类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageType {
    SdCard,
    SataSSD,
    NvmeSSD,
    HDD,
    Unknown,
}

impl DeviceCapabilities {
    /// 检测设备能力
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

    /// 根据设备参数分类存储配置
    pub(crate) fn classify_profile(
        cpu_cores: usize,
        memory_mb: u64,
        storage: StorageType,
    ) -> StorageProfile {
        if storage == StorageType::SdCard {
            return StorageProfile::Embedded;
        }
        if cpu_cores <= 2 || memory_mb < 1024 {
            return StorageProfile::Embedded;
        }
        if storage == StorageType::NvmeSSD && cpu_cores >= 4 && memory_mb >= 8192 {
            return StorageProfile::Server;
        }
        StorageProfile::Standard
    }
}

impl ResolvedConfig {
    /// 自动检测并生成配置
    pub fn auto_detect() -> Self {
        let caps = DeviceCapabilities::detect();
        Self::from_profile(caps.profile)
    }

    /// 根据指定配置生成配置
    pub fn from_profile(profile: StorageProfile) -> Self {
        match profile {
            StorageProfile::Embedded => Self {
                profile: StorageProfile::Embedded,
                region_capacity: 131_072,
                stripe_size: 128,
                physical_partition: false,
                gc_dead_ratio_threshold: 0.7,
                gc_background_thread: false,
                gc_interval_secs: 0,
                flush_policy: FlushStrategy::Group,
                fsync_on_write: false,
                zone_map_enabled: true,
                field_index_enabled: true,
                plan_cache_capacity: 50,
                max_index_memory_mb: 32,
            },
            StorageProfile::Standard => Self {
                profile: StorageProfile::Standard,
                region_capacity: 65_536,
                stripe_size: 64,
                physical_partition: false,
                gc_dead_ratio_threshold: 0.5,
                gc_background_thread: false,
                gc_interval_secs: 0,
                flush_policy: FlushStrategy::Group,
                fsync_on_write: true,
                zone_map_enabled: true,
                field_index_enabled: true,
                plan_cache_capacity: 200,
                max_index_memory_mb: 128,
            },
            StorageProfile::Server => Self {
                profile: StorageProfile::Server,
                region_capacity: 65_536,
                stripe_size: 64,
                physical_partition: true,
                gc_dead_ratio_threshold: 0.4,
                gc_background_thread: true,
                gc_interval_secs: 60,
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
// 全局配置单例
// ========================================================================
// STATIC_OK: OnceLock全局配置，初始化后只读
static GLOBAL_CONFIG: OnceLock<ResolvedConfig> = OnceLock::new();

/// 获取全局已解析配置
pub fn global_config() -> &'static ResolvedConfig {
    GLOBAL_CONFIG.get_or_init(|| {
        if let Ok(profile_str) = std::env::var("PKSDB_PROFILE") {
            let profile = match profile_str.to_lowercase().as_str() {
                "embedded" | "raspberry" | "pi" | "edge" => StorageProfile::Embedded,
                "server" | "cloud" | "nvme" => StorageProfile::Server,
                _ => StorageProfile::Standard,
            };
            return ResolvedConfig::from_profile(profile);
        }
        ResolvedConfig::auto_detect()
    })
}

/// 强制设置全局配置（用于测试）
pub fn set_global_config(config: ResolvedConfig) -> &'static ResolvedConfig {
    GLOBAL_CONFIG
        .set(config)
        .expect("set_global_config: global config already initialized");
    GLOBAL_CONFIG
        .get()
        .expect("set succeeded, get must succeed")
}

// ========================================================================
// 平台检测辅助函数
// ========================================================================

fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn total_memory_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
            for line in content.lines() {
                if line.starts_with("MemTotal:") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        if let Ok(kb) = parts[1].parse::<u64>() {
                            return kb / 1024;
                        }
                    }
                }
            }
        }
        2048
    }
    #[cfg(target_os = "windows")]
    {
        4096
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        2048
    }
}

fn detect_storage_type() -> StorageType {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/block") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("mmcblk") {
                    return StorageType::SdCard;
                }
                if name.starts_with("nvme") {
                    return StorageType::NvmeSSD;
                }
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
        StorageType::SataSSD
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        StorageType::Unknown
    }
}
