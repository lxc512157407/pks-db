/// GPU 加速动态阈值与设备检测
///
/// 管理 GPU 加速的动态阈值（批量/全扫场景自动切换）
/// 经验阈值（PCIe 传输 ~0.5 µs/row + 内核启动 ~10 µs）：
///   - 批量向量距离：GPU_DISTANCE_THRESHOLD = 1000 个候选向量
///   - BM25 批量评分：GPU_BM25_THRESHOLD = 5000 个 posting
///   - 全表扫描过滤：GPU_SCAN_THRESHOLD = 5000 行
///   - 批量插入：GPU_INSERT_THRESHOLD = 10000 行
use std::sync::OnceLock;

/// GPU 向量距离计算阈值（候选向量数）
pub static GPU_DISTANCE_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1000);
/// GPU BM25 批量评分阈值（posting 数）
pub static GPU_BM25_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 全表扫描阈值（行数）
pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 批量插入阈值（行数）
pub static GPU_INSERT_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(10000);

/// 自定义 GPU 阈值（运行时可调）
pub fn set_gpu_thresholds(
    distance: Option<usize>,
    bm25: Option<usize>,
    scan: Option<usize>,
    insert: Option<usize>,
) {
    use std::sync::atomic::Ordering;
    if let Some(v) = distance {
        GPU_DISTANCE_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = bm25 {
        GPU_BM25_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = scan {
        GPU_SCAN_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = insert {
        GPU_INSERT_THRESHOLD.store(v, Ordering::Relaxed);
    }
}

/// GPU 是否可用（运行时检测，全局只检测一次）
static GPU_AVAILABLE: OnceLock<bool> = OnceLock::new();

/// 检测 GPU 是否可用
pub fn is_gpu_available() -> bool {
    *GPU_AVAILABLE.get_or_init(|| {
        #[cfg(feature = "gpu")]
        {
            detect_vulkan_device()
        }
        #[cfg(not(feature = "gpu"))]
        {
            false
        }
    })
}

/// Vulkan 设备检测
#[cfg(feature = "gpu")]
fn detect_vulkan_device() -> bool {
    use ash::vk;
    let entry = match unsafe { ash::Entry::load() } {
        Ok(e) => e,
        Err(_) => return false,
    };
    let app_info = vk::ApplicationInfo::default()
        .application_name(c"pks-db")
        .api_version(vk::API_VERSION_1_0);
    let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
    let instance = match unsafe { entry.create_instance(&create_info, None) } {
        Ok(i) => i,
        Err(_) => return false,
    };
    let physical_devices = match unsafe { instance.enumerate_physical_devices() } {
        Ok(d) => d,
        Err(_) => {
            unsafe {
                instance.destroy_instance(None);
            }
            return false;
        }
    };
    let has_compute = physical_devices.iter().any(|&pd| {
        let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        props
            .iter()
            .any(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
    });
    unsafe {
        instance.destroy_instance(None);
    }
    has_compute
}
