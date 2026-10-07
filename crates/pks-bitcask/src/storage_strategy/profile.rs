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
    /// 提前触发系数（默认 0.8）：dead_ratio ≥ threshold × 本值时提前触发 GC。
    /// 例如 threshold=0.5, trigger=0.8 → dead_ratio ≥ 0.4 就触发（不等满 0.5）。
    /// 1.0 = 关闭提前触发（回到纯大周期 GC 旧行为）。
    pub gc_dead_ratio_trigger: f64,
    /// 低水位系数（默认 0.3）：GC 后目标是把 dead_ratio 压到 threshold × 本值。
    /// 与 trigger 构成高低水位滞回，避免 dead_ratio 在触发线附近抖动导致频繁空转。
    /// 例如 threshold=0.5, low_watermark=0.3 → 压缩到 dead_ratio < 0.15。
    pub gc_dead_ratio_low_watermark: f64,
    /// 快速检查间隔（秒）：双时钟里的小周期，用于提前触发检查。
    /// 0 = 用默认值 60s。配合 trigger 使用。
    pub gc_check_interval_secs: u64,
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
    pub fn classify_profile(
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
                gc_dead_ratio_trigger: 0.8,
                gc_dead_ratio_low_watermark: 0.3,
                gc_check_interval_secs: 60,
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
                gc_dead_ratio_trigger: 0.8,
                gc_dead_ratio_low_watermark: 0.3,
                gc_check_interval_secs: 60,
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
                gc_dead_ratio_trigger: 0.8,
                gc_dead_ratio_low_watermark: 0.3,
                gc_check_interval_secs: 60,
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
        // 🟠-8 修复（审计报告 27）：原实现硬编码 4096MB，使 NVMe+多核+大内存的
        // Windows 机器永远无法分类为 Server。改用 GlobalMemoryStatusEx 读取真实
        // 物理内存（FFI 声明，不引入新 crate 依赖，与 crypto/rng.rs 同样模式）。
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        #[link(name = "advapi32")]
    unsafe extern "system" {
            fn GlobalMemoryStatusEx(lpBuffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        // SAFETY: 传入正确初始化 dw_length 的结构体指针；API 仅填充字段。
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 && status.ull_total_phys > 0 {
            status.ull_total_phys / (1024 * 1024)
        } else {
            4096 // Fallback（保守值），仅在 API 失败时使用
        }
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
        // 🟠-8 修复（审计报告 27）：原实现硬编码 SataSSD，使 NVMe Windows 机器
        // 永远无法分类为 Server（classify_profile 需 NvmeSSD）→ 得 Standard（无
        // 后台 GC、无物理分区、plan_cache 仅 200）。改为枚举物理驱动器，NVMe
        // 命中则 NvmeSSD，否则保守返回 SataSSD。
        //
        // BATCH6-🟡-3.1 排除备注：当前实现已调用 detect_storage_type_windows()
        // 扫描注册表 SCSI\\NVMe 控制器（profile.rs:309-379），命中则返回 NvmeSSD。
        // 仅当注册表扫描失败/无 NVMe 时才 fallback SataSSD，这是正确的保守行为。
        detect_storage_type_windows().unwrap_or(StorageType::SataSSD)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        StorageType::Unknown
    }
}

/// Windows 存储类型探测：检测是否存在 NVMe 设备。
///
/// 优先用注册表枚举 SCSI 总线上的 NVMe 控制器（`SCSI\\NVMe` 友好名）；
/// 若不可得则用 `wmic`/PowerShell 的退化路径。这里采用最稳的"检查系统盘符
/// 所在设备的旋转特性 + 设备名包含 nvme"组合。为避免引入新依赖与外部进程
/// 调用，用最保守的纯注册表扫描：遍历 `SYSTEM\CurrentControlSet\Enum\SCSI`
/// 查找含 "NVMe" 的设备标识。
#[cfg(target_os = "windows")]
fn detect_storage_type_windows() -> Option<StorageType> {
    use std::os::windows::ffi::OsStrExt as _;

    // 注册表 API（advapi32，系统自带）
    #[repr(C)]
    struct Hkey(*mut std::ffi::c_void);
    type RegHandle = *mut std::ffi::c_void;

    unsafe extern "system" {
        fn RegOpenKeyExW(
            hKey: RegHandle,
            lpSubKey: *const u16,
            ulOptions: u32,
            samDesired: u32,
            phkResult: *mut RegHandle,
        ) -> i32;
        fn RegEnumKeyW(
            hKey: RegHandle,
            dwIndex: u32,
            lpName: *const u16,
            lpcchName: *mut u32,
        ) -> i32;
        fn RegCloseKey(hKey: RegHandle) -> i32;
    }
    const HKEY_LOCAL_MACHINE: RegHandle = 0x8000_0002u32 as RegHandle;
    const KEY_READ: u32 = 0x2_0019;
    const ERROR_NO_MORE_ITEMS: i32 = 259;

    let _ = Hkey(std::ptr::null_mut()); // 占位，保证类型存在（避免未使用警告）

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey = to_wide(r"SYSTEM\CurrentControlSet\Enum\SCSI");
    let mut handle: RegHandle = std::ptr::null_mut();
    // SAFETY: 打开只读注册表键，传入合法路径与出参指针。
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &mut handle,
        )
    } != 0
    {
        return None;
    }
    // 遍历子键名，匹配 NVMe 控制器（如 "Disk&Ven_NVMe&Prod_..."、含 "NVMe" 子串）
    let mut found_nvme = false;
    let mut idx: u32 = 0;
    loop {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: len 标注 buf 容量，API 写入以 0 结尾的 UTF-16。
        let rc = unsafe { RegEnumKeyW(handle, idx, buf.as_mut_ptr(), &mut len) };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != 0 {
            break;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if name.to_ascii_uppercase().contains("NVME") {
            found_nvme = true;
            break;
        }
        idx += 1;
    }
    // SAFETY: `handle` 来自一次成功的 RegOpenKeyExW 调用（失败时已提前 return），
    // 关闭一个有效 HKEY 不会造成悬垂或别名问题；此后不再使用 handle。
    unsafe { RegCloseKey(handle) };
    if found_nvme {
        Some(StorageType::NvmeSSD)
    } else {
        None // 无法判定非 NVMe（旋转特性需更复杂探测），调用方 fallback SataSSD
    }
}
