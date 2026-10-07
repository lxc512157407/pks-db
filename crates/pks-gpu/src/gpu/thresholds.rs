/// GPU 加速动态阈值与设备检测
///
/// 管理 GPU 加速的动态阈值（批量/全扫场景自动切换）
/// 经验阈值（PCIe 传输 ~0.5 µs/row + 内核启动 ~10 µs）：
// STATIC_OK: 原子GPU阈值，运行时可调
// STATIC_OK: 原子GPU阈值，运行时可调
// STATIC_OK: 原子GPU阈值，运行时可调
// STATIC_OK: 原子GPU阈值，运行时可调
// STATIC_OK: 原子GPU阈值，运行时可调
// STATIC_OK: 原子GPU阈值，运行时可调
///   - SM9 批量验签：GPU_SM9_VERIFY_THRESHOLD = 32 个签名（配对重，阈值低）
use std::sync::OnceLock;

/// GPU 向量距离计算阈值（候选向量数）
pub static GPU_DISTANCE_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1000);
/// GPU BM25 批量评分阈值（posting 数）
pub static GPU_BM25_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 全表扫描阈值（行数）— 粗筛，避免极小批次走 GPU
pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 全表扫描字节阈值（传输总量）— 主判据
///
/// scan_filter 上传数据 = row_count × field_count × 8 字节（u64 保序编码）。
/// PCIe 4.0 x16 有效带宽 ~8GB/s，kernel 启动 ~10µs 固定开销；
/// 经验盈亏平衡点 ≈ 40KB（上传+下载往返能被 GPU 并行计算摊薄）。
///
/// 此阈值比单纯行数更可靠：5000 行×1 列(40KB) 与 500 行×10 列(40KB)
/// 传输开销相同，应走相同路径。
pub static GPU_SCAN_BYTES_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(40_960);
/// GPU 聚合 reduce 阈值（元素数）
///
/// reduce 是计算密集型（tree reduce），GPU 优势明显。
/// 阈值设为 50k 元素（~200KB f32 数据），PCIe 传输 ~25µs，GPU reduce ~5µs。
pub static GPU_REDUCE_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(50_000);
/// GPU 批量插入阈值（行数）
pub static GPU_INSERT_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(10000);
/// GPU SM2 批量验签阈值（签名数）。
/// 注意：SM2/SM9 GPU 标量乘法经实测无效（逐位 mod_mul 串行依赖），
/// public_api 已固定走 CPU，此阈值仅保留供 RL 调优器记录，
/// 当前不会触发 GPU 路径。
pub static GPU_SM2_VERIFY_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(64);
/// GPU SM3 批量哈希阈值（消息数）：哈希轻量，需要更大批量摊薄 PCIe 传输
pub static GPU_SM3_HASH_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(256);
/// GPU SM9 批量验签阈值（签名数）。
/// 注意：同 SM2，GPU 路径已禁用，此阈值仅保留兼容。
pub static GPU_SM9_VERIFY_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(32);

/// 自定义 GPU 阈值（运行时可调，由 CAMAL 调优器 + RL agent 驱动）
#[allow(clippy::too_many_arguments)]
pub fn set_gpu_thresholds(
    distance: Option<usize>,
    bm25: Option<usize>,
    scan: Option<usize>,
    insert: Option<usize>,
    scan_bytes: Option<usize>,
    reduce: Option<usize>,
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
    // plan26 阶段 4：scan_bytes（PCIe 传输字节数盈亏平衡点）与
    // reduce（聚合元素数）两阈值补进 setter——executor.rs 有真实消费点
    //（scan_filter 字节判定 / tree reduce），此前 dashboard 调不到。
    if let Some(v) = scan_bytes {
        GPU_SCAN_BYTES_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = reduce {
        GPU_REDUCE_THRESHOLD.store(v, Ordering::Relaxed);
    }
}

/// 设置密码学 GPU 阈值（由 CAMAL 调优器在 WorkloadProfile 变化时调用）
///
/// 传入 None 的维度保持不变，仅调整指定维度。
pub fn set_crypto_gpu_thresholds(
    sm2_verify: Option<usize>,
    sm3_hash: Option<usize>,
    sm9_verify: Option<usize>,
) {
    use std::sync::atomic::Ordering;
    if let Some(v) = sm2_verify {
        GPU_SM2_VERIFY_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = sm3_hash {
        GPU_SM3_HASH_THRESHOLD.store(v, Ordering::Relaxed);
    }
    if let Some(v) = sm9_verify {
        GPU_SM9_VERIFY_THRESHOLD.store(v, Ordering::Relaxed);
    }
}

// STATIC_OK: OnceLock初始化后只读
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
    // SAFETY: ash::Entry::load() 仅加载 Vulkan 动态库入口，无前置不变量，失败由 match Err 跳过。
    let entry = match unsafe { ash::Entry::load() } {
        Ok(e) => e,
        Err(_) => return false,
    };
    let app_info = vk::ApplicationInfo::default()
        .application_name(c"pks-db")
        .api_version(vk::API_VERSION_1_0);
    let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
    // SAFETY: entry 合法；create_info 合法（含 ApplicationInfo）；本函数为探测，成功实例在末尾 destroy_instance 释放。
    let instance = match unsafe { entry.create_instance(&create_info, None) } {
        Ok(i) => i,
        Err(_) => return false,
    };
    // SAFETY: instance 合法；枚举物理设备无副作用。
    let physical_devices = match unsafe { instance.enumerate_physical_devices() } {
        Ok(d) => d,
        Err(_) => {
            // SAFETY: instance 为合法但枚举失败的探测实例，提前释放避免泄漏。
            unsafe {
                instance.destroy_instance(None);
            }
            return false;
        }
    };
    let has_compute = physical_devices.iter().any(|&pd| {
        // SAFETY: instance 与 pd（来自 enumerate_physical_devices）均合法；查询队列族属性无副作用。
        let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        props
            .iter()
            .any(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
    });
    // SAFETY: instance 为合法探测实例，函数返回前释放（仅查询 compute 能力，不持有其他资源）。
    unsafe {
        instance.destroy_instance(None);
    }
    has_compute
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// 恢复默认值（测试隔离：阈值是全局静态，测完还原防串扰其他测试）
    struct ThresholdGuard;

    impl ThresholdGuard {
        fn new() -> Self {
            ThresholdGuard
        }
    }

    impl Drop for ThresholdGuard {
        fn drop(&mut self) {
            GPU_DISTANCE_THRESHOLD.store(1000, Ordering::Relaxed);
            GPU_BM25_THRESHOLD.store(5000, Ordering::Relaxed);
            GPU_SCAN_THRESHOLD.store(5000, Ordering::Relaxed);
            GPU_SCAN_BYTES_THRESHOLD.store(40_960, Ordering::Relaxed);
            GPU_REDUCE_THRESHOLD.store(50_000, Ordering::Relaxed);
            GPU_INSERT_THRESHOLD.store(10_000, Ordering::Relaxed);
            GPU_SM2_VERIFY_THRESHOLD.store(64, Ordering::Relaxed);
            GPU_SM3_HASH_THRESHOLD.store(256, Ordering::Relaxed);
            GPU_SM9_VERIFY_THRESHOLD.store(32, Ordering::Relaxed);
        }
    }

    #[test]
    fn default_threshold_values() {
        // 默认值是调优决策的锚点（dashboard/RL 调优器依赖），锁死防漂移
        assert_eq!(GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed), 1000);
        assert_eq!(GPU_BM25_THRESHOLD.load(Ordering::Relaxed), 5000);
        assert_eq!(GPU_SCAN_THRESHOLD.load(Ordering::Relaxed), 5000);
        assert_eq!(GPU_SCAN_BYTES_THRESHOLD.load(Ordering::Relaxed), 40_960);
        assert_eq!(GPU_REDUCE_THRESHOLD.load(Ordering::Relaxed), 50_000);
        assert_eq!(GPU_INSERT_THRESHOLD.load(Ordering::Relaxed), 10_000);
        assert_eq!(GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed), 64);
        assert_eq!(GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed), 256);
        assert_eq!(GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed), 32);
    }

    #[test]
    fn set_gpu_thresholds_updates_all_dimensions() {
        let _g = ThresholdGuard::new();
        set_gpu_thresholds(Some(111), Some(222), Some(333), Some(444), Some(555), Some(666));
        assert_eq!(GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed), 111);
        assert_eq!(GPU_BM25_THRESHOLD.load(Ordering::Relaxed), 222);
        assert_eq!(GPU_SCAN_THRESHOLD.load(Ordering::Relaxed), 333);
        assert_eq!(GPU_INSERT_THRESHOLD.load(Ordering::Relaxed), 444);
        assert_eq!(GPU_SCAN_BYTES_THRESHOLD.load(Ordering::Relaxed), 555);
        assert_eq!(GPU_REDUCE_THRESHOLD.load(Ordering::Relaxed), 666);
    }

    #[test]
    fn set_gpu_thresholds_none_preserves() {
        let _g = ThresholdGuard::new();
        set_gpu_thresholds(Some(1234), None, None, None, None, None);
        assert_eq!(GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed), 1234);
        assert_eq!(GPU_BM25_THRESHOLD.load(Ordering::Relaxed), 5000, "None 维度应保持不变");
        assert_eq!(GPU_SCAN_THRESHOLD.load(Ordering::Relaxed), 5000);
    }

    #[test]
    fn set_crypto_thresholds_updates_and_preserves() {
        let _g = ThresholdGuard::new();
        set_crypto_gpu_thresholds(Some(10), None, Some(20));
        assert_eq!(GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed), 10);
        assert_eq!(GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed), 256, "None 维度保持");
        assert_eq!(GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed), 20);
    }

    #[test]
    fn is_gpu_available_is_stable() {
        // OnceLock 语义：两次调用同值；无 gpu feature 时恒 false
        let a = is_gpu_available();
        let b = is_gpu_available();
        assert_eq!(a, b);
        #[cfg(not(feature = "gpu"))]
        assert!(!a, "无 gpu feature 时应恒 false");
    }
}
