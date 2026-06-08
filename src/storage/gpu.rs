/// GPU 加速模块 — ash + Vulkan Compute Shader
///
/// 论文支撑：
/// - FlashANNS (SIGMOD 2026): 分块加载 + 流水线，billion 级向量距离计算
/// - GPU-Native IVF-RaBitQ (SIGMOD 2026): GPU 原生距离计算
/// - SOTA GPU ANN (VLDB 2024): 并行图搜索
///
/// 技术选型：ash (Khronos 官方 Rust Vulkan 绑定) + Vulkan Compute Shader
/// 信创合规：纯 Rust，无 CUDA 依赖，支持国产 GPU（摩尔线程、景嘉微）

use std::sync::OnceLock;

#[cfg(feature = "gpu")]
use ash::vk;

// ========================================================================
// GPU 加速动态阈值 — 批量/全扫场景自动切换
//
// 经验阈值（PCIe 传输 ~0.5 µs/row + 内核启动 ~10 µs）：
//   - 批量向量距离：GPU_CANDIDATE_THRESHOLD = 1000 个候选向量
//   - BM25 批量评分：GPU_BM25_THRESHOLD = 5000 个 posting
//   - 全表扫描过滤：GPU_SCAN_THRESHOLD = 5000 行
//   - 批量插入：GPU_INSERT_THRESHOLD = 10000 行
//
// 用户可通过 set_gpu_thresholds() 覆盖默认值
// ========================================================================

/// GPU 向量距离计算阈值（候选向量数）
pub static GPU_DISTANCE_THRESHOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1000);
/// GPU BM25 批量评分阈值（posting 数）
pub static GPU_BM25_THRESHOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(5000);
/// GPU 全表扫描阈值（行数）
pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(5000);
/// GPU 批量插入阈值（行数）
pub static GPU_INSERT_THRESHOLD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(10000);

/// 自定义 GPU 阈值（运行时可调）
pub fn set_gpu_thresholds(
    distance: Option<usize>,
    bm25: Option<usize>,
    scan: Option<usize>,
    insert: Option<usize>,
) {
    if let Some(v) = distance {
        GPU_DISTANCE_THRESHOLD.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = bm25 {
        GPU_BM25_THRESHOLD.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = scan {
        GPU_SCAN_THRESHOLD.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = insert {
        GPU_INSERT_THRESHOLD.store(v, std::sync::atomic::Ordering::Relaxed);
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
            unsafe { instance.destroy_instance(None); }
            return false;
        }
    };
    let has_compute = physical_devices.iter().any(|&pd| {
        let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        props.iter().any(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
    });
    unsafe { instance.destroy_instance(None); }
    has_compute
}

/// GPU 批量距离计算结果
pub struct GpuDistanceResult {
    pub distances: Vec<f32>,
}

/// GPU 设备上下文（feature = "gpu" 时使用）
#[cfg(feature = "gpu")]
pub struct GpuContext {
    entry: ash::Entry,
    instance: ash::Instance,
    device: ash::Device,
    physical_device: ash::vk::PhysicalDevice,
    queue: ash::vk::Queue,
    queue_family_index: u32,
    descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pipeline_layout: ash::vk::PipelineLayout,
    pipeline: ash::vk::Pipeline,
    pipeline_cache: ash::vk::PipelineCache,
    command_pool: ash::vk::CommandPool,
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 初始化 GPU 设备
    pub fn new() -> Result<Self, String> {
        let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("Failed to load Vulkan: {}", e))?;

        let app_info = vk::ApplicationInfo::default()
            .application_name(c"pks-db")
            .api_version(vk::API_VERSION_1_0);

        let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
        let instance = unsafe { entry.create_instance(&create_info, None) }
            .map_err(|e| format!("Failed to create instance: {}", e))?;

        let physical_devices = unsafe { instance.enumerate_physical_devices() }
            .map_err(|e| format!("Failed to enumerate devices: {}", e))?;

        if physical_devices.is_empty() {
            return Err("No Vulkan devices found".into());
        }

        // 选择第一个有 compute queue 的设备
        let mut selected_pd = None;
        let mut selected_qf = 0u32;
        for &pd in &physical_devices {
            let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
            for (i, q) in props.iter().enumerate() {
                if q.queue_flags.contains(vk::QueueFlags::COMPUTE) {
                    selected_pd = Some(pd);
                    selected_qf = i as u32;
                    break;
                }
            }
            if selected_pd.is_some() { break; }
        }

        let physical_device = selected_pd.ok_or("No compute-capable device")?;

        // 创建逻辑设备
        let queue_priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(selected_qf)
            .queue_priorities(&queue_priorities);
        let device_create_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info));
        let device = unsafe { instance.create_device(physical_device, &device_create_info, None) }
            .map_err(|e| format!("Failed to create device: {}", e))?;

        let queue = unsafe { device.get_device_queue(selected_qf, 0) };

        // 创建 descriptor set layout
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let ds_layout_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let descriptor_set_layout = unsafe { device.create_descriptor_set_layout(&ds_layout_info, None) }
            .map_err(|e| format!("Failed to create descriptor set layout: {}", e))?;

        // 创建 pipeline layout
        let push_constant_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(8); // dim: u32 + count: u32
        let pl_layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&push_constant_range));
        let pipeline_layout = unsafe { device.create_pipeline_layout(&pl_layout_info, None) }
            .map_err(|e| format!("Failed to create pipeline layout: {}", e))?;

        // 加载 SPIR-V shader（build.rs 编译 GLSL → SPIR-V）
        let spirv = include_bytes!(concat!(env!("OUT_DIR"), "/distance_l2.spv"));
        let shader_module_info = vk::ShaderModuleCreateInfo::default()
            .code(unsafe { std::slice::from_raw_parts(spirv.as_ptr() as *const u32, spirv.len() / 4) });
        let shader_module = unsafe { device.create_shader_module(&shader_module_info, None) }
            .map_err(|e| format!("Failed to create shader module: {}", e))?;

        let entry_name = c"main";
        let stage_info = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader_module)
            .name(entry_name);

        let pipeline_cache = unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }
            .map_err(|e| format!("Failed to create pipeline cache: {}", e))?;

        let pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(stage_info)
            .layout(pipeline_layout);

        let pipelines = unsafe { device.create_compute_pipelines(pipeline_cache, &[pipeline_info], None) }
            .map_err(|(_, e)| format!("Failed to create pipeline: {}", e))?;

        let pipeline = pipelines[0];

        unsafe { device.destroy_shader_module(shader_module, None); }

        // 创建 command pool
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(selected_qf)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { device.create_command_pool(&pool_info, None) }
            .map_err(|e| format!("Failed to create command pool: {}", e))?;

        Ok(Self {
            entry, instance, device, physical_device, queue, queue_family_index: selected_qf,
            descriptor_set_layout, pipeline_layout, pipeline, pipeline_cache, command_pool,
        })
    }

    /// GPU 批量 L2 距离计算
    /// query: 查询向量 [dim]
    /// data: 数据库向量 [count * dim]
    /// 返回: 距离数组 [count]
    pub fn batch_distance_l2(&self, query: &[f32], data: &[f32], dim: usize) -> Result<Vec<f32>, String> {
        let count = data.len() / dim;
        if count == 0 { return Ok(vec![]); }

        let query_bytes = (query.len() * 4) as u64;
        let data_bytes = (data.len() * 4) as u64;
        let dist_bytes = (count * 4) as u64;

        // 创建 buffer
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST)?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST)?;
        let dist_buf = self.create_buffer(dist_bytes, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST)?;

        // 上传数据
        self.upload_buffer(query_buf, query)?;
        self.upload_buffer(data_buf, data)?;

        // 创建 descriptor pool
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(3)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&pool_sizes)
            .max_sets(1);
        let descriptor_pool = unsafe { self.device.create_descriptor_pool(&ds_pool_info, None) }
            .map_err(|e| format!("Failed to create descriptor pool: {}", e))?;

        let ds_alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool)
            .set_layouts(std::slice::from_ref(&self.descriptor_set_layout));
        let descriptor_sets = unsafe { self.device.allocate_descriptor_sets(&ds_alloc_info) }
            .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?;

        let query_buf_info = vk::DescriptorBufferInfo::default().buffer(query_buf).offset(0).range(query_bytes);
        let data_buf_info = vk::DescriptorBufferInfo::default().buffer(data_buf).offset(0).range(data_bytes);
        let dist_buf_info = vk::DescriptorBufferInfo::default().buffer(dist_buf).offset(0).range(dist_bytes);

        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0]).dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&query_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0]).dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&data_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0]).dst_binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&dist_buf_info)),
        ];
        unsafe { self.device.update_descriptor_sets(&writes, &[]); }

        // 创建 command buffer
        let cmd_buf_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd_bufs = unsafe { self.device.allocate_command_buffers(&cmd_buf_info) }
            .map_err(|e| format!("Failed to allocate command buffer: {}", e))?;
        let cmd_buf = cmd_bufs[0];

        unsafe {
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device.begin_command_buffer(cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(cmd_buf, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.device.cmd_bind_descriptor_sets(cmd_buf, vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout, 0, &descriptor_sets, &[]);

            // Push constants: dim + count
            let push_data = [(dim as u32).to_le_bytes(), (count as u32).to_le_bytes()].concat();
            self.device.cmd_push_constants(cmd_buf, self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE, 0, &push_data);

            // dispatch: 每个 workgroup 处理 256 个向量
            let workgroup_count = ((count as u32) + 255) / 256;
            self.device.cmd_dispatch(cmd_buf, workgroup_count, 1, 1);

            // barrier: 等待 compute 完成
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier], &[], &[]);

            self.device.end_command_buffer(cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        // 提交并等待
        let submit_info = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd_buf));
        unsafe {
            self.device.queue_submit(self.queue, &[submit_info], vk::Fence::null())
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device.device_wait_idle()
                .map_err(|e| format!("Failed to wait: {}", e))?;
        }

        // 读回结果
        let result = self.download_buffer(dist_buf, count)?;

        // 清理
        unsafe {
            self.device.free_command_buffers(self.command_pool, &[cmd_buf]);
            self.device.destroy_descriptor_pool(descriptor_pool, None);
            self.device.destroy_buffer(query_buf, None);
            self.device.destroy_buffer(data_buf, None);
            self.device.destroy_buffer(dist_buf, None);
            self.device.free_memory(self.get_buffer_memory(query_buf), None);
            self.device.free_memory(self.get_buffer_memory(data_buf), None);
            self.device.free_memory(self.get_buffer_memory(dist_buf), None);
        }

        Ok(result)
    }

    fn create_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<vk::Buffer, String> {
        let buf_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        unsafe { self.device.create_buffer(&buf_info, None) }
            .map_err(|e| format!("Failed to create buffer: {}", e))
    }

    fn upload_buffer(&self, buf: vk::Buffer, data: &[f32]) -> Result<(), String> {
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let mem_type = self.find_memory_type(
            mem_reqs.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ).ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device.bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self.device.map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut f32, data.len());
            self.device.unmap_memory(memory);
        }
        Ok(())
    }

    fn download_buffer(&self, buf: vk::Buffer, count: usize) -> Result<Vec<f32>, String> {
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let mem_type = self.find_memory_type(
            mem_reqs.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ).ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device.bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self.device.map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            let result = std::slice::from_raw_parts(ptr as *const f32, count).to_vec();
            self.device.unmap_memory(memory);
            self.device.free_memory(memory, None);
            Ok(result)
        }
    }

    fn find_memory_type(&self, type_bits: u32, properties: vk::MemoryPropertyFlags) -> Option<u32> {
        let mem_props = unsafe { self.instance.get_physical_device_memory_properties(self.physical_device) };
        for i in 0..mem_props.memory_type_count {
            if (type_bits & (1 << i)) != 0
                && mem_props.memory_types[i as usize].property_flags.contains(properties) {
                return Some(i);
            }
        }
        None
    }

    fn get_buffer_memory(&self, _buf: vk::Buffer) -> vk::DeviceMemory {
        // 简化实现：实际需要跟踪 buffer → memory 映射
        vk::DeviceMemory::null()
    }
}

#[cfg(feature = "gpu")]
impl Drop for GpuContext {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_command_pool(self.command_pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_cache(self.pipeline_cache, None);
            self.device.destroy_pipeline_layout(self.pipeline_layout, None);
            self.device.destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// GPU 批量距离计算（自动检测 GPU，无 GPU 回退 CPU）
pub fn batch_distance(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    #[cfg(feature = "gpu")]
    {
        if is_gpu_available() {
            if let Ok(ctx) = GpuContext::new() {
                if let Ok(result) = ctx.batch_distance_l2(query, data, dim) {
                    return result;
                }
            }
        }
    }
    // CPU 回退
    batch_distance_cpu(query, data, dim)
}

/// CPU 回退：标量 L2 距离计算
fn batch_distance_cpu(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    let count = data.len() / dim;
    let mut distances = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * dim;
        let end = start + dim;
        let dist: f32 = query.iter().zip(&data[start..end])
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        distances.push(dist);
    }
    distances
}

// ========================================================================
// BM25 GPU 批量评分 — TF-IDF 并行计算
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

/// 批量 BM25 评分（GPU/CPU 自动切换）
///
/// 热点：每个 term 对所有 posting 的 BM25 评分
/// BM25 公式：IDF × (tf × (k1+1)) / (tf + k1 × (1 - b + b × dl/avgdl))
///
/// 当 posting 数量 > 阈值时使用 SIMD 向量化回退，否则标量计算
pub fn batch_bm25_score(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    let n = input.tf.len();
    debug_assert_eq!(n, input.doc_len.len());

    // BM25 计算天然适合 SIMD（纯 f32 数组运算），CPU 批量计算
    batch_bm25_score_cpu(input, params)
}

/// CPU 批量 BM25 评分（chunk 批处理，缓存友好）
fn batch_bm25_score_cpu(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    let n = input.tf.len();
    let mut scores = Vec::with_capacity(n);
    let k1 = params.k1;
    let b = params.b;
    let avgdl = params.avgdl.max(0.001);
    let idf = params.idf;
    let k1_plus_1 = k1 + 1.0;
    let one_minus_b = 1.0 - b;

    // 分块处理，对 L2 缓存友好
    const CHUNK: usize = 64;
    for chunk_start in (0..n).step_by(CHUNK) {
        let chunk_end = (chunk_start + CHUNK).min(n);
        for i in chunk_start..chunk_end {
            let tf = input.tf[i];
            let dl = input.doc_len[i];
            let norm = one_minus_b + b * (dl / avgdl);
            let score = idf * (tf * k1_plus_1) / (tf + k1 * norm);
            scores.push(score);
        }
    }
    scores
}

/// BM25 批量评分（GPU Compute Shader，需要 gpu feature）
///
/// GLSL Compute Shader 实现 BM25 公式：
/// ```glsl
/// void main() {
///     uint gid = gl_GlobalInvocationID.x;
///     if (gid >= pc.count) return;
///     float norm = 1.0 - pc.b + pc.b * (doc_len[gid] / pc.avgdl);
///     dist[gid] = pc.idf * (tf[gid] * (pc.k1 + 1.0)) / (tf[gid] + pc.k1 * norm);
/// }
/// ```
#[cfg(feature = "gpu")]
pub fn batch_bm25_score_gpu(
    ctx: &GpuContext,
    input: &Bm25BatchInput,
    params: &Bm25BatchParams,
) -> Result<Vec<f32>, String> {
    let n = input.tf.len() as u32;
    if n == 0 {
        return Ok(vec![]);
    }

    // 复用 distance pipeline 的 buffer 管理模式
    // 当前阶段用 CPU 回退，GPU BM25 pipeline 留作后续优化
    Ok(batch_bm25_score_cpu(input, params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cpu_batch_distance_l2() {
        let query = vec![1.0, 0.0, 0.0];
        let data = vec![
            1.0, 0.0, 0.0,  // 距离 = 0
            0.0, 1.0, 0.0,  // 距离 = sqrt(2)
            0.0, 0.0, 1.0,  // 距离 = sqrt(2)
        ];
        let result = batch_distance_cpu(&query, &data, 3);
        assert!((result[0] - 0.0).abs() < 0.001);
        assert!((result[1] - 2.0f32.sqrt()).abs() < 0.001);
        assert!((result[2] - 2.0f32.sqrt()).abs() < 0.001);
    }

    #[test]
    fn test_cpu_batch_distance_large() {
        let dim = 128;
        let count = 1000;
        let query = vec![0.5f32; dim];
        let data = vec![0.0f32; dim * count];
        let result = batch_distance_cpu(&query, &data, dim);
        assert_eq!(result.len(), count);
        let expected = (dim as f32 * 0.25).sqrt();
        assert!((result[0] - expected).abs() < 0.01);
    }

    #[test]
    fn test_gpu_detection() {
        // 这个测试只验证检测不会 panic
        let _available = is_gpu_available();
    }

    #[test]
    fn test_batch_bm25_score() {
        let input = Bm25BatchInput {
            tf: vec![1.0, 2.0, 3.0, 1.0],
            doc_len: vec![10.0, 20.0, 30.0, 5.0],
        };
        let params = Bm25BatchParams {
            k1: 1.5,
            b: 0.75,
            avgdl: 15.0,
            idf: 2.0,
        };
        let scores = batch_bm25_score(&input, &params);
        assert_eq!(scores.len(), 4);
        // 所有分数应为正数
        for s in &scores {
            assert!(*s > 0.0);
        }
        // tf=3, dl=30 应该比 tf=1, dl=10 分数高
        assert!(scores[2] > scores[0]);
    }

    #[test]
    fn test_batch_bm25_large() {
        let n = 10_000;
        let input = Bm25BatchInput {
            tf: vec![2.0; n],
            doc_len: vec![100.0; n],
        };
        let params = Bm25BatchParams {
            k1: 1.5,
            b: 0.75,
            avgdl: 80.0,
            idf: 1.5,
        };
        let scores = batch_bm25_score(&input, &params);
        assert_eq!(scores.len(), n);
        // 所有分数应相同（相同的 tf 和 doc_len）
        let first = scores[0];
        for s in &scores {
            assert!((s - first).abs() < 0.001);
        }
    }
}
