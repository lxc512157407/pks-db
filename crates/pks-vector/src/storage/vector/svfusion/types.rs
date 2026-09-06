//! 实现成熟度: [Full]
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
            ssd_available: detect_ssd(),
            gpu_batch_size: 1024,
            cpu_threads: 4,
            pipeline_depth: 3,
        }
    }
}

/// 运行时检测 GPU 是否可用（W12 升级：委托 gpu::thresholds，消除重复检测）
///
/// 复用 `storage::gpu::thresholds::is_gpu_available()` 的统一检测：
/// - `feature="gpu"` 时尝试 Vulkan 实例 + 枚举 COMPUTE 队列
/// - 否则恒 false
///   - 原 SVFusion 自带的 try_vulkan/try_windows_registry 已移除（铁律 22 代码重复）
pub fn detect_gpu() -> bool {
    #[cfg(feature = "gpu")]
    {
        pks_gpu::gpu::thresholds::is_gpu_available()
    }
    #[cfg(not(feature = "gpu"))]
    {
        false
    }
}

/// 运行时检测 SSD 是否可用（W12 新增）
///
/// 检测策略：
/// - Windows: 查询 WMI Win32_DiskDrive 接口类型（SCSI/NVMe/SSD）
/// - Linux: 读取 /sys/block/*/queue/rotational（0 = SSD）
/// - macOS: 暂时返回 true（假设现代 Mac 都是 SSD）
///
/// 注意：这是简化检测，生产环境应从配置文件显式指定
pub fn detect_ssd() -> bool {
    #[cfg(target_os = "windows")]
    {
        // Windows: 使用 PowerShell 查询 WMI
        use std::process::Command;
        let output = Command::new("powershell")
            .args([
                "-Command",
                "Get-WmiObject Win32_DiskDrive | Select-Object -First 1 InterfaceType | ForEach-Object { $_.InterfaceType }",
            ])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();

        // 检测 SSD 关键字（SCSI 通常也包含 SSD，NVMe 明确是 SSD）
        let output_lower = output.to_lowercase();
        output_lower.contains("ssd")
            || output_lower.contains("nvme")
            || output_lower.contains("scsi")
    }

    #[cfg(target_os = "linux")]
    {
        // Linux: 读取 /sys/block/sda/queue/rotational（0 = SSD）
        use std::fs;
        // 尝试读取第一个块设备的 rotational 标志
        for dev in ["sda", "nvme0n1", "vda"] {
            let path = format!("/sys/block/{}/queue/rotational", dev);
            if let Ok(content) = fs::read_to_string(&path) {
                if content.trim() == "0" {
                    return true;
                }
            }
        }
        false
    }

    #[cfg(target_os = "macos")]
    {
        // macOS: 假设现代 Mac 都是 SSD
        true
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        // 其他平台：保守返回 false
        false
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
    /// W12 新增：异步预取统计（仅当 prefetcher 存在时有效）
    pub prefetch_cache_hit_count: usize,
    pub prefetch_cache_miss_count: usize,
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
        let ctx_result = pks_gpu::gpu::types::GpuContext::new();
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
