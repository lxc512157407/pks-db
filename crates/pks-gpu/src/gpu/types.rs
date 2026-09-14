//! GPU 加速模块公共类型定义
//!
//! 包含所有 GPU 模块共享的结构体、枚举和类型别名
//! 设计决策：将类型集中定义，方便跨子模块引用

// ========================================================================
// GPU 距离计算结果
// ========================================================================

/// GPU 批量距离计算结果
pub struct GpuDistanceResult {
    pub distances: Vec<f32>,
}

// ========================================================================
// SM2/SM9 标量乘法结果
// ========================================================================

/// SM2 批量标量乘法结果
pub struct Sm2MulResult {
    /// 结果点 x 坐标（每个 8 × u32）
    pub result_x: Vec<u32>,
    /// 结果点 y 坐标（每个 8 × u32）
    pub result_y: Vec<u32>,
    /// 无穷远标志（0=正常, 1=无穷远）
    pub result_inf: Vec<u32>,
}

/// SM9 批量标量乘法结果（复用 Sm2MulResult，都是 256-bit 曲线点）
pub type Sm9MulResult = Sm2MulResult;

// ========================================================================
// BM25 批量评分
// ========================================================================

/// BM25 批量评分输入：每个文档的 (tf, doc_len) 对
pub struct Bm25BatchInput {
    pub tf: Vec<f32>,
    pub doc_len: Vec<f32>,
}

/// BM25 批量评分参数
pub struct Bm25BatchParams {
    pub k1: f32,
    pub b: f32,
    pub avgdl: f32,
    pub idf: f32,
}

// ========================================================================
// GpuExecutor 相关类型
// ========================================================================

/// 列式过滤条件
#[derive(Debug, Clone)]
pub enum FilterOp {
    /// 等于
    Eq(FilterValue),
    /// 不等于
    Ne(FilterValue),
    /// 大于
    Gt(FilterValue),
    /// 大于等于
    Ge(FilterValue),
    /// 小于
    Lt(FilterValue),
    /// 小于等于
    Le(FilterValue),
    /// 范围 [min, max]
    Range(FilterValue, FilterValue),
    /// IN 集合
    In(Vec<FilterValue>),
}

/// 过滤值类型
#[derive(Debug, Clone)]
pub enum FilterValue {
    Int(i64),
    Float(f64),
    Str(String),
}

/// 列式过滤输入
#[derive(Debug, Clone)]
pub struct ColumnFilterInput {
    /// 列名
    pub column: String,
    /// 列数据（f64 数值列，字符串列需预编码）
    pub values: Vec<f64>,
    /// 过滤操作
    pub op: FilterOp,
    /// GPU8: 字符串列的原始值（用于精确字符串比较；数值列为 None）
    pub str_values: Option<Vec<String>>,
}

/// 扫描过滤结果
#[derive(Debug, Clone)]
pub struct ScanFilterResult {
    /// 满足条件的行号
    pub row_indices: Vec<u32>,
    /// 过滤后剩余行数
    pub count: usize,
}

/// 批量插入输入
#[derive(Debug, Clone)]
pub struct BatchInsertInput {
    /// 表名
    pub table: String,
    /// 行数据（JSON 序列化后的字节）
    pub rows: Vec<Vec<u8>>,
    /// 列名列表
    pub columns: Vec<String>,
}

/// 批量插入结果
#[derive(Debug, Clone)]
pub struct BatchInsertResult {
    /// 成功插入的行数
    pub inserted: usize,
    /// 序列化后的数据（可用于直接写入存储）
    pub serialized: Vec<u8>,
}

// ========================================================================
// GPU 设备上下文（feature = "gpu" 时使用）
// ========================================================================

/// GPU 设备上下文
#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub struct GpuContext {
    pub(crate) entry: ash::Entry,
    pub(crate) instance: ash::Instance,
    pub(crate) device: ash::Device,
    pub(crate) physical_device: ash::vk::PhysicalDevice,
    pub(crate) queue: ash::vk::Queue,
    pub(crate) queue_family_index: u32,
    // distance_l2 pipeline
    pub(crate) descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) pipeline: ash::vk::Pipeline,
    pub(crate) pipeline_cache: ash::vk::PipelineCache,
    pub(crate) command_pool: ash::vk::CommandPool,
    pub(crate) fence: ash::vk::Fence,
    pub(crate) cmd_buf: ash::vk::CommandBuffer,
    pub(crate) desc_pool: ash::vk::DescriptorPool,
    // SM2 标量乘法 pipeline
    pub(crate) sm2_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) sm2_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) sm2_pipeline: ash::vk::Pipeline,
    pub(crate) sm2_desc_pool: ash::vk::DescriptorPool,
    // SM9 标量乘法 pipeline
    pub(crate) sm9_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) sm9_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) sm9_pipeline: ash::vk::Pipeline,
    pub(crate) sm9_desc_pool: ash::vk::DescriptorPool,
    // SM3 哈希 pipeline
    pub(crate) sm3_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) sm3_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) sm3_pipeline: ash::vk::Pipeline,
    pub(crate) sm3_desc_pool: ash::vk::DescriptorPool,
    // 余弦距离 pipeline
    pub(crate) cos_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) cos_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) cos_pipeline: ash::vk::Pipeline,
    pub(crate) cos_desc_pool: ash::vk::DescriptorPool,
    // TOP-K pipeline
    pub(crate) topk_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) topk_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) topk_pipeline: ash::vk::Pipeline,
    pub(crate) topk_desc_pool: ash::vk::DescriptorPool,
    // scan_filter pipeline（P0-A：接通已有 shader）
    pub(crate) scan_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) scan_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) scan_pipeline: ash::vk::Pipeline,
    pub(crate) scan_desc_pool: ash::vk::DescriptorPool,
    // reduce pipeline（P4：GPU 聚合 reduce）
    pub(crate) reduce_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pub(crate) reduce_pipeline_layout: ash::vk::PipelineLayout,
    pub(crate) reduce_pipeline: ash::vk::Pipeline,
    pub(crate) reduce_desc_pool: ash::vk::DescriptorPool,
    // buffer → memory 映射（parking_lot::RwLock 保证线程安全，不会中毒）
    pub(crate) buffer_mem:
        parking_lot::RwLock<std::collections::HashMap<u64, ash::vk::DeviceMemory>>,
    // K5: buffer → 请求大小（字节）记录，与 buffer_mem 同步插入/移除，供 destroy_buffer 做池化 key
    pub(crate) buffer_size: parking_lot::RwLock<std::collections::HashMap<u64, u64>>,
    // K5: 通用 GPU buffer 池——按请求大小复用 (vk::Buffer + vk::DeviceMemory)，
    // 消除 distance/topk/sm3 等高频路径每次 create/destroy 的 Vulkan 分配开销。
    // 池类型定义在 buffer_pool.rs（自带锁、纯 bookkeeping、不做 Vulkan 调用）。
    pub(crate) buffer_pool: super::buffer_pool::VulkanBufferPool,
    // EC 标量乘法 buffer 池（SM2/SM9 共享，同步执行 submit_and_wait 无并发冲突）
    // 消除每次调用 create/destroy 6 个 buffer 的固定开销
    pub(crate) ec_pool: parking_lot::Mutex<EcBufferPool>,
}

/// K5: 每个请求大小的最大缓存条目数（防内存膨胀）—— 已迁移至 buffer_pool.rs
///
/// K5: 池化 buffer 的统一 usage flags（STORAGE + 双向 TRANSFER，覆盖所有调用点）
// 注：ash 0.38 的 BufferUsageFlags 在 const 上下文不支持 .union()/`|`；降级为 fn 以便编译。
// 当前无调用点（buffer_pool 特性未完成），待特性落地后再决定 const/fn 形态。
#[cfg(feature = "gpu")]
#[allow(dead_code)]
pub(crate) fn pooled_buffer_usage() -> ash::vk::BufferUsageFlags {
    ash::vk::BufferUsageFlags::STORAGE_BUFFER
        | ash::vk::BufferUsageFlags::TRANSFER_SRC
        | ash::vk::BufferUsageFlags::TRANSFER_DST
}

// ========================================================================
// EC 标量乘法 buffer 池（性能优化：消除每次 dispatch 的 buffer 创建开销）
// ========================================================================

/// EC 标量乘法所需的 6 个 GPU buffer 集合
#[cfg(feature = "gpu")]
#[derive(Clone, Copy)]
pub(crate) struct EcBuffers {
    pub(crate) scalar_buf: ash::vk::Buffer,
    pub(crate) px_buf: ash::vk::Buffer,
    pub(crate) py_buf: ash::vk::Buffer,
    pub(crate) rx_buf: ash::vk::Buffer,
    pub(crate) ry_buf: ash::vk::Buffer,
    pub(crate) inf_buf: ash::vk::Buffer,
}

/// EC buffer 池：持久化复用，按需扩容
///
/// px_buf/py_buf 固定 32 字节（256-bit 点坐标），永不扩容。
/// scalar_buf / rx_buf / ry_buf / inf_buf 按 batch 大小扩容，只增不减。
#[cfg(feature = "gpu")]
#[cfg(feature = "gpu")]
#[derive(Default)]
pub(crate) struct EcBufferPool {
    /// 当前池化的 buffer 集合（首次调用或扩容后建立）
    pub(crate) bufs: Option<EcBuffers>,
    /// scalar_buf 当前容量（字节）
    pub(crate) scalar_cap: u64,
    /// rx_buf / ry_buf 当前容量（字节，两者等长）
    pub(crate) result_cap: u64,
    /// inf_buf 当前容量（字节）
    pub(crate) inf_cap: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_op_variants_construct() {
        let i = FilterValue::Int(42);
        let f = FilterValue::Float(1.5);
        let s = FilterValue::Str("abc".to_string());

        assert!(matches!(FilterOp::Eq(i.clone()), FilterOp::Eq(_)));
        assert!(matches!(FilterOp::Ne(f.clone()), FilterOp::Ne(_)));
        assert!(matches!(FilterOp::Gt(i.clone()), FilterOp::Gt(_)));
        assert!(matches!(FilterOp::Ge(f.clone()), FilterOp::Ge(_)));
        assert!(matches!(FilterOp::Lt(i.clone()), FilterOp::Lt(_)));
        assert!(matches!(FilterOp::Le(f), FilterOp::Le(_)));
        assert!(matches!(FilterOp::Range(i.clone(), s.clone()), FilterOp::Range(_, _)));
        assert!(matches!(FilterOp::In(vec![i, s]), FilterOp::In(_)));
    }

    #[test]
    fn filter_value_clone_and_debug() {
        let v = FilterValue::Int(-7);
        let c = v.clone();
        assert!(matches!(c, FilterValue::Int(-7)));
        // Debug 派生可打印（ScanFilterResult 诊断路径依赖）
        let _ = format!("{:?}", FilterOp::Eq(FilterValue::Float(0.5)));
        let _ = format!("{:?}", FilterOp::In(vec![FilterValue::Str("x".into())]));
    }

    #[test]
    fn column_filter_input_fields() {
        let input = ColumnFilterInput {
            column: "amount".to_string(),
            values: vec![1.0, 2.0, 3.0],
            op: FilterOp::Gt(FilterValue::Float(1.5)),
            str_values: None,
        };
        assert_eq!(input.column, "amount");
        assert_eq!(input.values.len(), 3);
        assert!(input.str_values.is_none());
    }

    #[test]
    fn column_filter_input_with_str_values() {
        // GPU8：字符串列比较路径
        let input = ColumnFilterInput {
            column: "name".to_string(),
            values: vec![0.0; 3],
            op: FilterOp::Eq(FilterValue::Str("alice".to_string())),
            str_values: Some(vec!["alice".to_string(), "bob".to_string(), "carol".to_string()]),
        };
        assert_eq!(input.str_values.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn scan_filter_result_consistency() {
        let r = ScanFilterResult {
            row_indices: vec![0, 2, 4],
            count: 3,
        };
        assert_eq!(r.row_indices.len(), r.count, "count 应与 row_indices 等长");
    }

    #[test]
    fn batch_insert_types_roundtrip_shape() {
        let input = BatchInsertInput {
            table: "t".to_string(),
            rows: vec![b"{\"a\":1}".to_vec()],
            columns: vec!["a".to_string()],
        };
        assert_eq!(input.rows.len(), 1);
        let result = BatchInsertResult {
            inserted: 1,
            serialized: input.rows[0].clone(),
        };
        assert_eq!(result.inserted, 1);
        assert_eq!(result.serialized, b"{\"a\":1}");
    }

    #[test]
    fn bm25_types_shape() {
        let input = Bm25BatchInput {
            tf: vec![1.0, 2.0],
            doc_len: vec![10.0, 20.0],
        };
        let params = Bm25BatchParams {
            k1: 1.2,
            b: 0.75,
            avgdl: 15.0,
            idf: 3.5,
        };
        assert_eq!(input.tf.len(), input.doc_len.len());
        assert!((params.k1 - 1.2).abs() < f32::EPSILON);
    }

    #[test]
    fn sm2_result_shape() {
        // 每点 8×u32 = 256-bit 坐标不变量
        let r = Sm2MulResult {
            result_x: vec![0u32; 8],
            result_y: vec![0u32; 8],
            result_inf: vec![0u32; 1],
        };
        assert_eq!(r.result_x.len(), 8);
        assert_eq!(r.result_y.len(), 8);
        // Sm9MulResult 是类型别名，同构
        let sm9: Sm9MulResult = r;
        assert_eq!(sm9.result_x.len(), 8);
    }

    #[test]
    fn gpu_distance_result_shape() {
        let r = GpuDistanceResult {
            distances: vec![0.5, 1.0, 1.5],
        };
        assert_eq!(r.distances.len(), 3);
    }
}
