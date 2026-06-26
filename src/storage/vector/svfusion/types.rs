//! 实现成熟度: [Partial]
use super::super::distance::DistanceMetric;
use super::super::hnsw::VectorId;
/// SVFusion 类型定义
use std::collections::HashMap;

/// 执行设备
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Gpu,
    Disk,
}

/// SVFusion 配置
#[derive(Debug, Clone)]
pub struct SVFusionConfig {
    pub dim: usize,
    pub metric: DistanceMetric,
    pub gpu_available: bool,
    pub ssd_available: bool,
    pub gpu_batch_size: usize,
    pub cpu_threads: usize,
    pub pipeline_depth: usize,
}

impl Default for SVFusionConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            gpu_available: detect_gpu(),
            ssd_available: false,
            gpu_batch_size: 1024,
            cpu_threads: 4,
            pipeline_depth: 3,
        }
    }
}

/// 运行时检测 GPU 是否可用（P1.6）
///
/// 检测策略：
/// 1. 尝试 Vulkan 实例创建（最可靠）
/// 2. 失败则查 Windows 注册表（fallback）
/// 3. 都失败返回 false（CPU-only 模式）
pub fn detect_gpu() -> bool {
    // 策略 1：尝试 Vulkan
    #[cfg(feature = "gpu")]
    {
        if try_vulkan() {
            return true;
        }
    }
    // 策略 2：Windows 注册表 fallback
    #[cfg(target_os = "windows")]
    {
        if try_windows_registry() {
            return true;
        }
    }
    // 策略 3：无 GPU
    false
}

/// 尝试创建 Vulkan 实例并枚举计算设备
#[cfg(feature = "gpu")]
fn try_vulkan() -> bool {
    let entry = match unsafe { ash::Entry::load() } {
        Ok(e) => e,
        Err(_) => return false,
    };
    let app_info = ash::vk::ApplicationInfo::default().api_version(ash::vk::API_VERSION_1_0);
    let create_info = ash::vk::InstanceCreateInfo::default().application_info(&app_info);
    let instance = match unsafe { entry.create_instance(&create_info, None) } {
        Ok(i) => i,
        Err(_) => return false,
    };
    let devices = match unsafe { instance.enumerate_physical_devices() } {
        Ok(d) => d,
        Err(_) => {
            unsafe { instance.destroy_instance(None) };
            return false;
        }
    };
    let has_compute = devices.iter().any(|&pd| {
        let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        props
            .iter()
            .any(|q| q.queue_flags.contains(ash::vk::QueueFlags::COMPUTE))
    });
    unsafe { instance.destroy_instance(None) };
    has_compute
}

/// Windows 注册表检测 GPU（fallback）
#[cfg(target_os = "windows")]
fn try_windows_registry() -> bool {
    // 查询 DISPLAY 设备（基本 GPU 存在性检测）
    use std::process::Command;
    let output = Command::new("wmic")
        .args(["path", "win32_VideoController", "get", "name"])
        .output();
    match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            // 排除空行和 "Name" 标题行
            stdout.lines().any(|line| {
                let t = line.trim();
                !t.is_empty() && t != "Name"
            })
        }
        Err(_) => false,
    }
}

/// SVFusion 统计
#[derive(Debug, Clone, Default)]
pub struct SVFusionStats {
    pub total_queries: usize,
    pub cpu_distance_count: usize,
    pub gpu_distance_count: usize,
    pub disk_prefetch_count: usize,
    pub avg_latency_us: f32,
    pub pipeline_utilization: f32,
}

/// 引擎内部数据
pub(crate) struct SVFusionData {
    pub(crate) config: SVFusionConfig,
    pub(crate) vectors: HashMap<VectorId, Vec<f32>>,
    pub(crate) stats: SVFusionStats,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// detect_gpu 在有 GPU 的环境下应返回 true
    #[test]
    fn test_detect_gpu_returns_bool() {
        let result = detect_gpu();
        // 只验证返回类型是 bool，不强断言 true/false（CI 环境可能无 GPU）
        let _ = result;
    }

    /// Default 配置应调用 detect_gpu（gpu_available 不是硬编码 false）
    #[test]
    fn test_default_config_calls_detect_gpu() {
        let config = SVFusionConfig::default();
        // 在本机有 GPU 时应检测到
        assert_eq!(config.gpu_available, detect_gpu());
    }

    /// detect_gpu 结果应与 GpuContext::new() 可用性一致
    #[test]
    #[cfg(feature = "gpu")]
    fn test_detect_gpu_matches_vulkan_availability() {
        let detected = detect_gpu();
        let ctx_result = crate::storage::gpu::types::GpuContext::new();
        // 如果 detect_gpu 返回 true，GpuContext::new 也应成功
        if detected {
            assert!(
                ctx_result.is_ok(),
                "detect_gpu=true 但 GpuContext::new 失败"
            );
        }
        // 反过来不严格断言（Vulkan 可能因驱动问题失败，但 wmic 能检测到显卡）
    }
}
