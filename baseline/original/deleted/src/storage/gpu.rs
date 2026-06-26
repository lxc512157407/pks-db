/// GPU 鍔犻€熸ā鍧?鈥?ash + Vulkan Compute Shader
///
/// 璁烘枃鏀拺锛?/// - FlashANNS (SIGMOD 2026): 鍒嗗潡鍔犺浇 + 娴佹按绾匡紝billion 绾у悜閲忚窛绂昏绠?/// - GPU-Native IVF-RaBitQ (SIGMOD 2026): GPU 鍘熺敓璺濈璁＄畻
/// - SOTA GPU ANN (VLDB 2024): 骞惰鍥炬悳绱?///
/// 鎶€鏈€夊瀷锛歛sh (Khronos 瀹樻柟 Rust Vulkan 缁戝畾) + Vulkan Compute Shader
/// 淇″垱鍚堣锛氱函 Rust锛屾棤 CUDA 渚濊禆锛屾敮鎸佸浗浜?GPU锛堟懇灏旂嚎绋嬨€佹櫙鍢夊井锛?use std::sync::OnceLock;

#[cfg(feature = "gpu")]
use ash::vk;
#[cfg(feature = "gpu")]
use ash::vk::Handle;

// ========================================================================
// GPU 鍔犻€熷姩鎬侀槇鍊?鈥?鎵归噺/鍏ㄦ壂鍦烘櫙鑷姩鍒囨崲
//
// 缁忛獙闃堝€硷紙PCIe 浼犺緭 ~0.5 碌s/row + 鍐呮牳鍚姩 ~10 碌s锛夛細
//   - 鎵归噺鍚戦噺璺濈锛欸PU_CANDIDATE_THRESHOLD = 1000 涓€欓€夊悜閲?//   - BM25 鎵归噺璇勫垎锛欸PU_BM25_THRESHOLD = 5000 涓?posting
//   - 鍏ㄨ〃鎵弿杩囨护锛欸PU_SCAN_THRESHOLD = 5000 琛?//   - 鎵归噺鎻掑叆锛欸PU_INSERT_THRESHOLD = 10000 琛?//
// 鐢ㄦ埛鍙€氳繃 set_gpu_thresholds() 瑕嗙洊榛樿鍊?// ========================================================================

/// GPU 鍚戦噺璺濈璁＄畻闃堝€硷紙鍊欓€夊悜閲忔暟锛?pub static GPU_DISTANCE_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1000);
/// GPU BM25 鎵归噺璇勫垎闃堝€硷紙posting 鏁帮級
pub static GPU_BM25_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 鍏ㄨ〃鎵弿闃堝€硷紙琛屾暟锛?pub static GPU_SCAN_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(5000);
/// GPU 鎵归噺鎻掑叆闃堝€硷紙琛屾暟锛?pub static GPU_INSERT_THRESHOLD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(10000);

/// 鑷畾涔?GPU 闃堝€硷紙杩愯鏃跺彲璋冿級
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

/// GPU 鏄惁鍙敤锛堣繍琛屾椂妫€娴嬶紝鍏ㄥ眬鍙娴嬩竴娆★級
static GPU_AVAILABLE: OnceLock<bool> = OnceLock::new();

/// 妫€娴?GPU 鏄惁鍙敤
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

/// Vulkan 璁惧妫€娴?#[cfg(feature = "gpu")]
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

/// GPU 鎵归噺璺濈璁＄畻缁撴灉
pub struct GpuDistanceResult {
    pub distances: Vec<f32>,
}

/// GPU 璁惧涓婁笅鏂囷紙feature = "gpu" 鏃朵娇鐢級
#[cfg(feature = "gpu")]
pub struct GpuContext {
    entry: ash::Entry,
    instance: ash::Instance,
    device: ash::Device,
    physical_device: ash::vk::PhysicalDevice,
    queue: ash::vk::Queue,
    queue_family_index: u32,
    // distance_l2 pipeline
    descriptor_set_layout: ash::vk::DescriptorSetLayout,
    pipeline_layout: ash::vk::PipelineLayout,
    pipeline: ash::vk::Pipeline,
    pipeline_cache: ash::vk::PipelineCache,
    command_pool: ash::vk::CommandPool,
    // 鎸佷箙鍖栬祫婧愶細澶嶇敤 fence + command buffer + descriptor pool
    fence: ash::vk::Fence,
    cmd_buf: ash::vk::CommandBuffer,
    desc_pool: ash::vk::DescriptorPool,
    // SM2 鏍囬噺涔樻硶 pipeline
    sm2_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    sm2_pipeline_layout: ash::vk::PipelineLayout,
    sm2_pipeline: ash::vk::Pipeline,
    sm2_desc_pool: ash::vk::DescriptorPool,
    // SM9 鏍囬噺涔樻硶 pipeline
    sm9_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    sm9_pipeline_layout: ash::vk::PipelineLayout,
    sm9_pipeline: ash::vk::Pipeline,
    sm9_desc_pool: ash::vk::DescriptorPool,
    // SM3 鍝堝笇 pipeline锛? 涓?binding锛歮essages, hashes锛?    sm3_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    sm3_pipeline_layout: ash::vk::PipelineLayout,
    sm3_pipeline: ash::vk::Pipeline,
    sm3_desc_pool: ash::vk::DescriptorPool,
    // 浣欏鸡璺濈 pipeline锛堜笌 L2 鐩稿悓鐨?3 binding 鎺ュ彛锛?    cos_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    cos_pipeline_layout: ash::vk::PipelineLayout,
    cos_pipeline: ash::vk::Pipeline,
    cos_desc_pool: ash::vk::DescriptorPool,
    // TOP-K pipeline锛? 涓?binding锛歷alues, indices, topk_indices, topk_values锛?    topk_descriptor_set_layout: ash::vk::DescriptorSetLayout,
    topk_pipeline_layout: ash::vk::PipelineLayout,
    topk_pipeline: ash::vk::Pipeline,
    topk_desc_pool: ash::vk::DescriptorPool,
    // buffer 鈫?memory 鏄犲皠锛圧wLock 淇濊瘉绾跨▼瀹夊叏锛?    buffer_mem: std::sync::RwLock<std::collections::HashMap<u64, ash::vk::DeviceMemory>>,
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 鍒濆鍖?GPU 璁惧
    pub fn new() -> Result<Self, String> {
        let entry =
            unsafe { ash::Entry::load() }.map_err(|e| format!("Failed to load Vulkan: {}", e))?;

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

        // 閫夋嫨绗竴涓湁 compute queue 鐨勮澶?        let mut selected_pd = None;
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
            if selected_pd.is_some() {
                break;
            }
        }

        let physical_device = selected_pd.ok_or("No compute-capable device")?;

        // 鍒涘缓閫昏緫璁惧
        let queue_priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(selected_qf)
            .queue_priorities(&queue_priorities);
        let device_create_info =
            vk::DeviceCreateInfo::default().queue_create_infos(std::slice::from_ref(&queue_info));
        let device = unsafe { instance.create_device(physical_device, &device_create_info, None) }
            .map_err(|e| format!("Failed to create device: {}", e))?;

        let queue = unsafe { device.get_device_queue(selected_qf, 0) };

        // 鍒涘缓 descriptor set layout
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
        let descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&ds_layout_info, None) }
                .map_err(|e| format!("Failed to create descriptor set layout: {}", e))?;

        // 鍒涘缓 pipeline layout
        let push_constant_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(8); // dim: u32 + count: u32
        let pl_layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&push_constant_range));
        let pipeline_layout = unsafe { device.create_pipeline_layout(&pl_layout_info, None) }
            .map_err(|e| format!("Failed to create pipeline layout: {}", e))?;

        // 鍔犺浇 SPIR-V shader锛坆uild.rs 缂栬瘧 GLSL 鈫?SPIR-V锛?        let spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/distance_l2.spv"));
        let spirv_words: Vec<u32> = spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let shader_module_info = vk::ShaderModuleCreateInfo::default().code(&spirv_words);
        let shader_module = unsafe { device.create_shader_module(&shader_module_info, None) }
            .map_err(|e| format!("Failed to create shader module: {}", e))?;

        let entry_name = c"main";
        let stage_info = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader_module)
            .name(entry_name);

        let pipeline_cache =
            unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }
                .map_err(|e| format!("Failed to create pipeline cache: {}", e))?;

        let pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(stage_info)
            .layout(pipeline_layout);

        let pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create pipeline: {}", e))?;

        let pipeline = pipelines[0];

        unsafe {
            device.destroy_shader_module(shader_module, None);
        }

        // 鍒涘缓 command pool
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(selected_qf)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = unsafe { device.create_command_pool(&pool_info, None) }
            .map_err(|e| format!("Failed to create command pool: {}", e))?;

        // 棰勫垎閰嶆寔涔呭寲 fence锛堝凡 signaled 鐘舵€侊紝棣栨 wait 鐩存帴杩斿洖锛?        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        let fence = unsafe { device.create_fence(&fence_info, None) }
            .map_err(|e| format!("Failed to create fence: {}", e))?;

        // 棰勫垎閰?command buffer
        let cmd_buf_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let cmd_buf = unsafe { device.allocate_command_buffers(&cmd_buf_info) }
            .map_err(|e| format!("Failed to allocate command buffer: {}", e))?[0];

        // 棰勫垎閰?descriptor pool锛堟敮鎸?3 涓?binding锛岃冻澶熷鐢級
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(3)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&pool_sizes)
            .max_sets(1);
        let desc_pool = unsafe { device.create_descriptor_pool(&ds_pool_info, None) }
            .map_err(|e| format!("Failed to create descriptor pool: {}", e))?;

        // ============================================================
        // SM2 鏍囬噺涔樻硶 pipeline锛? 涓?binding锛歴calars, point_x, point_y, result_x, result_y, result_inf锛?        // ============================================================
        let sm2_bindings = [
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
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(5)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let sm2_ds_layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&sm2_bindings);
        let sm2_descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&sm2_ds_layout_info, None) }
                .map_err(|e| format!("Failed to create SM2 descriptor set layout: {}", e))?;

        let sm2_push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(4); // count: u32
        let sm2_pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&sm2_descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&sm2_push_range));
        let sm2_pipeline_layout = unsafe { device.create_pipeline_layout(&sm2_pl_info, None) }
            .map_err(|e| format!("Failed to create SM2 pipeline layout: {}", e))?;

        let sm2_spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/sm2_scalar_mul.spv"));
        let sm2_spirv_words: Vec<u32> = sm2_spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let sm2_module_info = vk::ShaderModuleCreateInfo::default().code(&sm2_spirv_words);
        let sm2_shader_module = unsafe { device.create_shader_module(&sm2_module_info, None) }
            .map_err(|e| format!("Failed to create SM2 shader module: {}", e))?;

        let sm2_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(sm2_shader_module)
            .name(entry_name);
        let sm2_pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(sm2_stage)
            .layout(sm2_pipeline_layout);
        let sm2_pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[sm2_pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create SM2 pipeline: {}", e))?;
        let sm2_pipeline = sm2_pipelines[0];
        unsafe {
            device.destroy_shader_module(sm2_shader_module, None);
        }

        let sm2_pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(6)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let sm2_ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&sm2_pool_sizes)
            .max_sets(1);
        let sm2_desc_pool = unsafe { device.create_descriptor_pool(&sm2_ds_pool_info, None) }
            .map_err(|e| format!("Failed to create SM2 descriptor pool: {}", e))?;

        // ============================================================
        // SM9 鏍囬噺涔樻硶 pipeline锛堜笌 SM2 鐩稿悓鐨?6 binding 鎺ュ彛锛屽姞杞?sm9_scalar_mul.spv锛?        // ============================================================
        let sm9_bindings = [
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
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
            vk::DescriptorSetLayoutBinding::default()
                .binding(5)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let sm9_ds_layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&sm9_bindings);
        let sm9_descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&sm9_ds_layout_info, None) }
                .map_err(|e| format!("Failed to create SM9 descriptor set layout: {}", e))?;

        let sm9_push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(4);
        let sm9_pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&sm9_descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&sm9_push_range));
        let sm9_pipeline_layout = unsafe { device.create_pipeline_layout(&sm9_pl_info, None) }
            .map_err(|e| format!("Failed to create SM9 pipeline layout: {}", e))?;

        let sm9_spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/sm9_scalar_mul.spv"));
        let sm9_spirv_words: Vec<u32> = sm9_spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let sm9_module_info = vk::ShaderModuleCreateInfo::default().code(&sm9_spirv_words);
        let sm9_shader_module = unsafe { device.create_shader_module(&sm9_module_info, None) }
            .map_err(|e| format!("Failed to create SM9 shader module: {}", e))?;

        let sm9_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(sm9_shader_module)
            .name(entry_name);
        let sm9_pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(sm9_stage)
            .layout(sm9_pipeline_layout);
        let sm9_pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[sm9_pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create SM9 pipeline: {}", e))?;
        let sm9_pipeline = sm9_pipelines[0];
        unsafe {
            device.destroy_shader_module(sm9_shader_module, None);
        }

        let sm9_pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(6)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let sm9_ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&sm9_pool_sizes)
            .max_sets(1);
        let sm9_desc_pool = unsafe { device.create_descriptor_pool(&sm9_ds_pool_info, None) }
            .map_err(|e| format!("Failed to create SM9 descriptor pool: {}", e))?;

        // ============================================================
        // SM3 鍝堝笇 pipeline锛? 涓?binding锛歮essages, hashes锛?        // ============================================================
        let sm3_bindings = [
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
        ];
        let sm3_ds_layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&sm3_bindings);
        let sm3_descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&sm3_ds_layout_info, None) }
                .map_err(|e| format!("Failed to create SM3 descriptor set layout: {}", e))?;

        let sm3_push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(4); // count: u32
        let sm3_pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&sm3_descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&sm3_push_range));
        let sm3_pipeline_layout = unsafe { device.create_pipeline_layout(&sm3_pl_info, None) }
            .map_err(|e| format!("Failed to create SM3 pipeline layout: {}", e))?;

        let sm3_spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/sm3_hash.spv"));
        let sm3_spirv_words: Vec<u32> = sm3_spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let sm3_module_info = vk::ShaderModuleCreateInfo::default().code(&sm3_spirv_words);
        let sm3_shader_module = unsafe { device.create_shader_module(&sm3_module_info, None) }
            .map_err(|e| format!("Failed to create SM3 shader module: {}", e))?;

        let sm3_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(sm3_shader_module)
            .name(entry_name);
        let sm3_pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(sm3_stage)
            .layout(sm3_pipeline_layout);
        let sm3_pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[sm3_pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create SM3 pipeline: {}", e))?;
        let sm3_pipeline = sm3_pipelines[0];
        unsafe {
            device.destroy_shader_module(sm3_shader_module, None);
        }

        let sm3_pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(2)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let sm3_ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&sm3_pool_sizes)
            .max_sets(1);
        let sm3_desc_pool = unsafe { device.create_descriptor_pool(&sm3_ds_pool_info, None) }
            .map_err(|e| format!("Failed to create SM3 descriptor pool: {}", e))?;

        // ============================================================
        // 浣欏鸡璺濈 pipeline锛堜笌 L2 鐩稿悓鐨?3 binding 鎺ュ彛锛?        // ============================================================
        let cos_bindings = [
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
        let cos_ds_layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&cos_bindings);
        let cos_descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&cos_ds_layout_info, None) }
                .map_err(|e| format!("Failed to create cosine descriptor set layout: {}", e))?;

        let cos_push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(8); // dim: u32 + count: u32
        let cos_pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&cos_descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&cos_push_range));
        let cos_pipeline_layout = unsafe { device.create_pipeline_layout(&cos_pl_info, None) }
            .map_err(|e| format!("Failed to create cosine pipeline layout: {}", e))?;

        let cos_spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/distance_cosine.spv"));
        let cos_spirv_words: Vec<u32> = cos_spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let cos_module_info = vk::ShaderModuleCreateInfo::default().code(&cos_spirv_words);
        let cos_shader_module = unsafe { device.create_shader_module(&cos_module_info, None) }
            .map_err(|e| format!("Failed to create cosine shader module: {}", e))?;

        let cos_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(cos_shader_module)
            .name(entry_name);
        let cos_pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(cos_stage)
            .layout(cos_pipeline_layout);
        let cos_pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[cos_pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create cosine pipeline: {}", e))?;
        let cos_pipeline = cos_pipelines[0];
        unsafe {
            device.destroy_shader_module(cos_shader_module, None);
        }

        let cos_pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(3)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let cos_ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&cos_pool_sizes)
            .max_sets(1);
        let cos_desc_pool = unsafe { device.create_descriptor_pool(&cos_ds_pool_info, None) }
            .map_err(|e| format!("Failed to create cosine descriptor pool: {}", e))?;

        // ============================================================
        // TOP-K pipeline锛? 涓?binding锛歷alues, indices, topk_indices, topk_values锛?        // ============================================================
        let topk_bindings = [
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
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE),
        ];
        let topk_ds_layout_info =
            vk::DescriptorSetLayoutCreateInfo::default().bindings(&topk_bindings);
        let topk_descriptor_set_layout =
            unsafe { device.create_descriptor_set_layout(&topk_ds_layout_info, None) }
                .map_err(|e| format!("Failed to create TOP-K descriptor set layout: {}", e))?;

        let topk_push_range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(8); // n: u32 + k: u32
        let topk_pl_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&topk_descriptor_set_layout))
            .push_constant_ranges(std::slice::from_ref(&topk_push_range));
        let topk_pipeline_layout = unsafe { device.create_pipeline_layout(&topk_pl_info, None) }
            .map_err(|e| format!("Failed to create TOP-K pipeline layout: {}", e))?;

        let topk_spirv_bytes = include_bytes!(concat!(env!("OUT_DIR"), "/topk.spv"));
        let topk_spirv_words: Vec<u32> = topk_spirv_bytes
            .chunks_exact(4)
            .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let topk_module_info = vk::ShaderModuleCreateInfo::default().code(&topk_spirv_words);
        let topk_shader_module = unsafe { device.create_shader_module(&topk_module_info, None) }
            .map_err(|e| format!("Failed to create TOP-K shader module: {}", e))?;

        let topk_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(topk_shader_module)
            .name(entry_name);
        let topk_pipeline_info = vk::ComputePipelineCreateInfo::default()
            .stage(topk_stage)
            .layout(topk_pipeline_layout);
        let topk_pipelines =
            unsafe { device.create_compute_pipelines(pipeline_cache, &[topk_pipeline_info], None) }
                .map_err(|(_, e)| format!("Failed to create TOP-K pipeline: {}", e))?;
        let topk_pipeline = topk_pipelines[0];
        unsafe {
            device.destroy_shader_module(topk_shader_module, None);
        }

        let topk_pool_sizes = [vk::DescriptorPoolSize::default()
            .descriptor_count(4)
            .ty(vk::DescriptorType::STORAGE_BUFFER)];
        let topk_ds_pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&topk_pool_sizes)
            .max_sets(1);
        let topk_desc_pool = unsafe { device.create_descriptor_pool(&topk_ds_pool_info, None) }
            .map_err(|e| format!("Failed to create TOP-K descriptor pool: {}", e))?;

        Ok(Self {
            entry,
            instance,
            device,
            physical_device,
            queue,
            queue_family_index: selected_qf,
            descriptor_set_layout,
            pipeline_layout,
            pipeline,
            pipeline_cache,
            command_pool,
            fence,
            cmd_buf,
            desc_pool,
            sm2_descriptor_set_layout,
            sm2_pipeline_layout,
            sm2_pipeline,
            sm2_desc_pool,
            sm9_descriptor_set_layout,
            sm9_pipeline_layout,
            sm9_pipeline,
            sm9_desc_pool,
            sm3_descriptor_set_layout,
            sm3_pipeline_layout,
            sm3_pipeline,
            sm3_desc_pool,
            cos_descriptor_set_layout,
            cos_pipeline_layout,
            cos_pipeline,
            cos_desc_pool,
            topk_descriptor_set_layout,
            topk_pipeline_layout,
            topk_pipeline,
            topk_desc_pool,
            buffer_mem: std::sync::RwLock::new(std::collections::HashMap::new()),
        })
    }

    /// GPU 鎵归噺 L2 璺濈璁＄畻锛堟寔涔呭寲璧勬簮澶嶇敤锛屾棤閲嶅鍒涘缓寮€閿€锛?    pub fn batch_distance_l2(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let count = data.len() / dim;
        if count == 0 {
            return Ok(vec![]);
        }

        let query_bytes = (query.len() * 4) as u64;
        let data_bytes = (data.len() * 4) as u64;
        let dist_bytes = (count * 4) as u64;

        // 绛夊緟涓婁竴娆?GPU 鎿嶄綔瀹屾垚
        unsafe { self.device.wait_for_fences(&[self.fence], true, u64::MAX) }
            .map_err(|e| format!("Failed to wait fence: {}", e))?;

        // 鍒涘缓 buffer锛圴ulkan 瑕佹眰姣忔閲嶆柊鍒涘缓锛屽洜涓哄ぇ灏忓彲鑳藉彉鍖栵級
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let dist_buf = self.create_buffer(
            dist_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        // 涓婁紶鏁版嵁
        self.upload_buffer(query_buf, query)?;
        self.upload_buffer(data_buf, data)?;

        // 澶嶇敤 descriptor pool锛坮eset 娓呯┖鎵€鏈?set锛?        unsafe {
            self.device
                .reset_descriptor_pool(self.desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;

        let ds_alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.desc_pool)
            .set_layouts(std::slice::from_ref(&self.descriptor_set_layout));
        let descriptor_sets = unsafe { self.device.allocate_descriptor_sets(&ds_alloc_info) }
            .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?;

        let query_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(query_buf)
            .offset(0)
            .range(query_bytes);
        let data_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(data_buf)
            .offset(0)
            .range(data_bytes);
        let dist_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(dist_buf)
            .offset(0)
            .range(dist_bytes);

        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&query_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&data_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&dist_buf_info)),
        ];
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        // 澶嶇敤 command buffer锛坮eset 鍚庨噸鏂板綍鍒讹級
        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;

            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            // Push constants: dim + count
            let push_data = [(dim as u32).to_le_bytes(), (count as u32).to_le_bytes()].concat();
            self.device.cmd_push_constants(
                self.cmd_buf,
                self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push_data,
            );

            // dispatch: 姣忎釜 workgroup 澶勭悊 256 涓悜閲?            let workgroup_count = ((count as u32) + 255) / 256;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            // barrier: 绛夊緟 compute 瀹屾垚
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        // 鎻愪氦骞剁敤 fence 寮傛绛夊緟锛堟瘮 device_wait_idle 鏇撮珮鏁堬級
        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit_info], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        // 璇诲洖缁撴灉
        let result = self.download_buffer(dist_buf, count)?;

        // 閲婃斁鏈 buffer锛坉escriptor pool 涓嶉渶瑕侀噴鏀撅紝涓嬫 reset 鍗冲彲锛?        self.destroy_buffer(query_buf);
        self.destroy_buffer(data_buf);
        self.destroy_buffer(dist_buf);

        Ok(result)
    }

    /// GPU 鎵归噺浣欏鸡璺濈璁＄畻锛堜笌 L2 鐩稿悓鎺ュ彛锛岃繑鍥?1 - cosine_similarity锛?    pub fn batch_distance_cosine(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let count = data.len() / dim;
        if count == 0 {
            return Ok(vec![]);
        }

        let query_bytes = (query.len() * 4) as u64;
        let data_bytes = (data.len() * 4) as u64;
        let dist_bytes = (count * 4) as u64;

        unsafe {
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let dist_buf = self.create_buffer(
            dist_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        self.upload_buffer(query_buf, query)?;
        self.upload_buffer(data_buf, data)?;

        unsafe {
            self.device
                .reset_descriptor_pool(self.cos_desc_pool, vk::DescriptorPoolResetFlags::empty())
                .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        }

        let ds_alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.cos_desc_pool)
            .set_layouts(std::slice::from_ref(&self.cos_descriptor_set_layout));
        let descriptor_sets = unsafe {
            self.device
                .allocate_descriptor_sets(&ds_alloc_info)
                .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?
        };

        let query_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(query_buf)
            .offset(0)
            .range(query_bytes);
        let data_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(data_buf)
            .offset(0)
            .range(data_bytes);
        let dist_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(dist_buf)
            .offset(0)
            .range(dist_bytes);

        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&query_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&data_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&dist_buf_info)),
        ];
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;

            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.cos_pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.cos_pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            let push_data = [(dim as u32).to_le_bytes(), (count as u32).to_le_bytes()].concat();
            self.device.cmd_push_constants(
                self.cmd_buf,
                self.cos_pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push_data,
            );

            let workgroup_count = ((count as u32) + 255) / 256;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit_info], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        let result = self.download_buffer(dist_buf, count)?;

        self.destroy_buffer(query_buf);
        self.destroy_buffer(data_buf);
        self.destroy_buffer(dist_buf);

        Ok(result)
    }

    /// GPU TOP-K 閫夋嫨锛堣繑鍥炴渶灏忕殑 k 涓厓绱犵殑绱㈠紩鍜屽€硷級
    pub fn topk(&self, values: &[f32], k: usize) -> Result<(Vec<usize>, Vec<f32>), String> {
        let n = values.len();
        if n == 0 || k == 0 {
            return Ok((vec![], vec![]));
        }

        let k_clamped = k.min(n);
        let values_bytes = (n * 4) as u64;
        let indices_bytes = (n * 8) as u64;
        let topk_indices_bytes = ((n / 256 + 1) * k_clamped * 4) as u64;
        let topk_values_bytes = ((n / 256 + 1) * k_clamped * 4) as u64;

        unsafe {
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        let values_buf = self.create_buffer(values_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let indices_buf =
            self.create_buffer(indices_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let topk_indices_buf = self.create_buffer(
            topk_indices_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let topk_values_buf = self.create_buffer(
            topk_values_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        self.upload_buffer(values_buf, values)?;

        let indices_data: Vec<u32> = (0..n as u32).collect();
        let indices_f32: Vec<f32> = indices_data.iter().map(|&x| x as f32).collect();
        self.upload_buffer(indices_buf, &indices_f32)?;

        unsafe {
            self.device
                .reset_descriptor_pool(self.topk_desc_pool, vk::DescriptorPoolResetFlags::empty())
                .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        }

        let ds_alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.topk_desc_pool)
            .set_layouts(std::slice::from_ref(&self.topk_descriptor_set_layout));
        let descriptor_sets = unsafe {
            self.device
                .allocate_descriptor_sets(&ds_alloc_info)
                .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?
        };

        let values_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(values_buf)
            .offset(0)
            .range(values_bytes);
        let indices_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(indices_buf)
            .offset(0)
            .range(indices_bytes);
        let topk_indices_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(topk_indices_buf)
            .offset(0)
            .range(topk_indices_bytes);
        let topk_values_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(topk_values_buf)
            .offset(0)
            .range(topk_values_bytes);

        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&values_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&indices_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&topk_indices_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(3)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&topk_values_buf_info)),
        ];
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;

            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.topk_pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.topk_pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            let push_data = [(n as u32).to_le_bytes(), (k_clamped as u32).to_le_bytes()].concat();
            self.device.cmd_push_constants(
                self.cmd_buf,
                self.topk_pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push_data,
            );

            let workgroup_count = ((n as u32) + 255) / 256;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit_info], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        let topk_indices_raw =
            self.download_buffer_u32(topk_indices_buf, (n / 256 + 1) * k_clamped)?;
        let topk_values_raw = self.download_buffer(topk_values_buf, (n / 256 + 1) * k_clamped)?;

        self.destroy_buffer(values_buf);
        self.destroy_buffer(indices_buf);
        self.destroy_buffer(topk_indices_buf);
        self.destroy_buffer(topk_values_buf);

        let mut combined: Vec<(f32, usize)> = topk_indices_raw
            .into_iter()
            .zip(topk_values_raw.into_iter())
            .filter(|(idx, _)| *idx != u32::MAX)
            .map(|(idx, val)| (val, idx as usize))
            .collect();

        combined.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        combined.truncate(k_clamped);

        let indices: Vec<usize> = combined.iter().map(|(_, idx)| *idx).collect();
        let values: Vec<f32> = combined.iter().map(|(val, _)| *val).collect();

        Ok((indices, values))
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
        let mem_type = self
            .find_memory_type(
                mem_reqs.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device
                .bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut f32, data.len());
            self.device.unmap_memory(memory);
        }
        // 璺熻釜 buffer 鈫?memory 鏄犲皠
        self.buffer_mem
            .write()
            .unwrap()
            .insert(buf.as_raw(), memory);
        Ok(())
    }

    fn download_buffer(&self, buf: vk::Buffer, count: usize) -> Result<Vec<f32>, String> {
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let mem_type = self
            .find_memory_type(
                mem_reqs.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device
                .bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            let result = std::slice::from_raw_parts(ptr as *const f32, count).to_vec();
            self.device.unmap_memory(memory);
            // 璺熻釜鏄犲皠锛宒estroy_buffer 鏃剁粺涓€閲婃斁
            self.buffer_mem
                .write()
                .unwrap()
                .insert(buf.as_raw(), memory);
            Ok(result)
        }
    }

    /// 閲婃斁 buffer 鍙婂叾鍏宠仈鐨?device memory
    fn destroy_buffer(&self, buf: vk::Buffer) {
        let mem = self.buffer_mem.write().unwrap().remove(&buf.as_raw());
        unsafe {
            self.device.destroy_buffer(buf, None);
            if let Some(m) = mem {
                self.device.free_memory(m, None);
            }
        }
    }

    fn find_memory_type(&self, type_bits: u32, properties: vk::MemoryPropertyFlags) -> Option<u32> {
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical_device)
        };
        for i in 0..mem_props.memory_type_count {
            if (type_bits & (1 << i)) != 0
                && mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(properties)
            {
                return Some(i);
            }
        }
        None
    }

    /// 涓婁紶 u32 鏁版嵁鍒?GPU buffer
    fn upload_buffer_u32(&self, buf: vk::Buffer, data: &[u32]) -> Result<(), String> {
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let mem_type = self
            .find_memory_type(
                mem_reqs.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device
                .bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u32, data.len());
            self.device.unmap_memory(memory);
        }
        self.buffer_mem
            .write()
            .unwrap()
            .insert(buf.as_raw(), memory);
        Ok(())
    }

    /// 浠?GPU buffer 涓嬭浇 u32 鏁版嵁
    fn download_buffer_u32(&self, buf: vk::Buffer, count: usize) -> Result<Vec<u32>, String> {
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let mem_type = self
            .find_memory_type(
                mem_reqs.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or("No suitable memory type")?;
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(mem_reqs.size)
            .memory_type_index(mem_type);
        let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
            .map_err(|e| format!("Failed to allocate memory: {}", e))?;
        unsafe {
            self.device
                .bind_buffer_memory(buf, memory, 0)
                .map_err(|e| format!("Failed to bind memory: {}", e))?;
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            let result = std::slice::from_raw_parts(ptr as *const u32, count).to_vec();
            self.device.unmap_memory(memory);
            self.buffer_mem
                .write()
                .unwrap()
                .insert(buf.as_raw(), memory);
            Ok(result)
        }
    }

    /// GPU 鎵归噺 SM2 鏍囬噺涔樻硶锛堟寔涔呭寲 SM2 pipeline锛?    ///
    /// 杈撳叆锛歝ount 涓?256-bit 鏍囬噺锛堟瘡涓?8 脳 u32 灏忕搴忥級锛屽叡鐢ㄤ竴涓熀鐐?    /// 杈撳嚭锛歝ount 涓粨鏋滅偣 (x, y, inf_flag)
    pub fn batch_sm2_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<(Vec<u32>, Vec<u32>, Vec<u32>), String> {
        let count = scalars.len() / 8;
        if count == 0 || base_x.len() != 8 || base_y.len() != 8 {
            return Ok((vec![], vec![], vec![]));
        }

        let scalar_bytes = (scalars.len() * 4) as u64;
        let point_bytes = 32u64; // 8 * u32 = 32 bytes
        let result_bytes = (count * 8 * 4) as u64; // count * 8 u32
        let inf_bytes = (count * 4) as u64;

        // 绛夊緟涓婁竴娆?GPU 鎿嶄綔瀹屾垚
        unsafe { self.device.wait_for_fences(&[self.fence], true, u64::MAX) }
            .map_err(|e| format!("Failed to wait fence: {}", e))?;

        // 鍒涘缓 buffer
        let scalar_buf = self.create_buffer(scalar_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let px_buf = self.create_buffer(point_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let py_buf = self.create_buffer(point_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let rx_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let ry_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let inf_buf = self.create_buffer(
            inf_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        // 涓婁紶鏁版嵁
        self.upload_buffer_u32(scalar_buf, scalars)?;
        self.upload_buffer_u32(px_buf, base_x)?;
        self.upload_buffer_u32(py_buf, base_y)?;

        // 澶嶇敤 SM2 descriptor pool
        unsafe {
            self.device
                .reset_descriptor_pool(self.sm2_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset SM2 descriptor pool: {}", e))?;

        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.sm2_desc_pool)
            .set_layouts(std::slice::from_ref(&self.sm2_descriptor_set_layout));
        let descriptor_sets = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate SM2 descriptor sets: {}", e))?;

        let buf_infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(scalar_buf)
                .offset(0)
                .range(scalar_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(px_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(py_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(rx_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(ry_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(inf_buf)
                .offset(0)
                .range(inf_bytes),
        ];
        let writes: Vec<_> = (0..6)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(descriptor_sets[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&buf_infos[i]))
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        // 褰曞埗 command buffer
        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm2_pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm2_pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            // Push constant: count
            self.device.cmd_push_constants(
                self.cmd_buf,
                self.sm2_pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &(count as u32).to_le_bytes(),
            );

            // dispatch: 姣忎釜 workgroup 64 涓?invocation锛堜笌 shader local_size_x=64 鍖归厤锛?            let workgroup_count = ((count as u32) + 63) / 64;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            // barrier
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        // 鎻愪氦 + fence 绛夊緟
        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        // 璇诲洖缁撴灉
        let result_x = self.download_buffer_u32(rx_buf, count * 8)?;
        let result_y = self.download_buffer_u32(ry_buf, count * 8)?;
        let result_inf = self.download_buffer_u32(inf_buf, count)?;

        // 閲婃斁 buffer
        self.destroy_buffer(scalar_buf);
        self.destroy_buffer(px_buf);
        self.destroy_buffer(py_buf);
        self.destroy_buffer(rx_buf);
        self.destroy_buffer(ry_buf);
        self.destroy_buffer(inf_buf);

        Ok((result_x, result_y, result_inf))
    }

    /// GPU 鎵归噺 SM9 鏍囬噺涔樻硶锛堟寔涔呭寲 SM9 pipeline锛?    ///
    /// 鎺ュ彛涓?batch_sm2_scalar_mul 瀹屽叏涓€鑷达紝浣跨敤 SM9 鏇茬嚎 shader
    pub fn batch_sm9_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<(Vec<u32>, Vec<u32>, Vec<u32>), String> {
        let count = scalars.len() / 8;
        if count == 0 || base_x.len() != 8 || base_y.len() != 8 {
            return Ok((vec![], vec![], vec![]));
        }

        let scalar_bytes = (scalars.len() * 4) as u64;
        let point_bytes = 32u64;
        let result_bytes = (count * 8 * 4) as u64;
        let inf_bytes = (count * 4) as u64;

        unsafe { self.device.wait_for_fences(&[self.fence], true, u64::MAX) }
            .map_err(|e| format!("Failed to wait fence: {}", e))?;

        let scalar_buf = self.create_buffer(scalar_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let px_buf = self.create_buffer(point_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let py_buf = self.create_buffer(point_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let rx_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let ry_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let inf_buf = self.create_buffer(
            inf_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        self.upload_buffer_u32(scalar_buf, scalars)?;
        self.upload_buffer_u32(px_buf, base_x)?;
        self.upload_buffer_u32(py_buf, base_y)?;

        unsafe {
            self.device
                .reset_descriptor_pool(self.sm9_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset SM9 descriptor pool: {}", e))?;

        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.sm9_desc_pool)
            .set_layouts(std::slice::from_ref(&self.sm9_descriptor_set_layout));
        let descriptor_sets = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate SM9 descriptor sets: {}", e))?;

        let buf_infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(scalar_buf)
                .offset(0)
                .range(scalar_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(px_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(py_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(rx_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(ry_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(inf_buf)
                .offset(0)
                .range(inf_bytes),
        ];
        let writes: Vec<_> = (0..6)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(descriptor_sets[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&buf_infos[i]))
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm9_pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm9_pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            self.device.cmd_push_constants(
                self.cmd_buf,
                self.sm9_pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &(count as u32).to_le_bytes(),
            );

            let workgroup_count = ((count as u32) + 63) / 64;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        let result_x = self.download_buffer_u32(rx_buf, count * 8)?;
        let result_y = self.download_buffer_u32(ry_buf, count * 8)?;
        let result_inf = self.download_buffer_u32(inf_buf, count)?;

        self.destroy_buffer(scalar_buf);
        self.destroy_buffer(px_buf);
        self.destroy_buffer(py_buf);
        self.destroy_buffer(rx_buf);
        self.destroy_buffer(ry_buf);
        self.destroy_buffer(inf_buf);

        Ok((result_x, result_y, result_inf))
    }

    /// GPU 鎵归噺 SM3 鍝堝笇璁＄畻锛堟寔涔呭寲 SM3 pipeline锛?    ///
    /// 杈撳叆锛歝ount 涓?512-bit 娑堟伅鍧楋紙姣忎釜 16 脳 u32锛屽ぇ绔簭锛?    /// 杈撳嚭锛歝ount 涓?256-bit 鍝堝笇鍊硷紙姣忎釜 8 脳 u32锛?    pub fn batch_sm3_hash(&self, messages: &[u32]) -> Result<Vec<u32>, String> {
        let count = messages.len() / 16;
        if count == 0 {
            return Ok(vec![]);
        }

        let msg_bytes = (messages.len() * 4) as u64;
        let hash_bytes = (count * 8 * 4) as u64; // 姣忎釜鍝堝笇 8 涓?u32

        // 绛夊緟涓婁竴娆?GPU 鎿嶄綔瀹屾垚
        unsafe { self.device.wait_for_fences(&[self.fence], true, u64::MAX) }
            .map_err(|e| format!("Failed to wait fence: {}", e))?;

        // 鍒涘缓 buffer
        let msg_buf = self.create_buffer(msg_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let hash_buf = self.create_buffer(
            hash_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        // 涓婁紶鏁版嵁
        self.upload_buffer_u32(msg_buf, messages)?;

        // 澶嶇敤 descriptor pool
        unsafe {
            self.device
                .reset_descriptor_pool(self.sm3_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset SM3 descriptor pool: {}", e))?;

        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.sm3_desc_pool)
            .set_layouts(std::slice::from_ref(&self.sm3_descriptor_set_layout));
        let descriptor_sets = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate SM3 descriptor sets: {}", e))?;

        let msg_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(msg_buf)
            .offset(0)
            .range(msg_bytes);
        let hash_buf_info = vk::DescriptorBufferInfo::default()
            .buffer(hash_buf)
            .offset(0)
            .range(hash_bytes);

        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&msg_buf_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(descriptor_sets[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&hash_buf_info)),
        ];
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }

        // 褰曞埗 command buffer
        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;

            self.device.cmd_bind_pipeline(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm3_pipeline,
            );
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.sm3_pipeline_layout,
                0,
                &descriptor_sets,
                &[],
            );

            // Push constant: count
            self.device.cmd_push_constants(
                self.cmd_buf,
                self.sm3_pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &(count as u32).to_le_bytes(),
            );

            // dispatch: 姣忎釜 workgroup 澶勭悊 256 涓秷鎭?            let workgroup_count = ((count as u32) + 255) / 256;
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);

            // memory barrier
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );

            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))?;
        }

        // 鎻愪氦 + fence 绛夊緟
        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .map_err(|e| format!("Failed to wait fence: {}", e))?;
        }

        // 璇诲洖缁撴灉
        let result = self.download_buffer_u32(hash_buf, count * 8)?;

        // 閲婃斁 buffer
        self.destroy_buffer(msg_buf);
        self.destroy_buffer(hash_buf);

        Ok(result)
    }
}

#[cfg(feature = "gpu")]
impl Drop for GpuContext {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device
                .destroy_descriptor_pool(self.sm3_desc_pool, None);
            self.device.destroy_pipeline(self.sm3_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm3_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm3_descriptor_set_layout, None);
            self.device
                .destroy_descriptor_pool(self.sm9_desc_pool, None);
            self.device.destroy_pipeline(self.sm9_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm9_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm9_descriptor_set_layout, None);
            self.device
                .destroy_descriptor_pool(self.sm2_desc_pool, None);
            self.device.destroy_pipeline(self.sm2_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm2_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm2_descriptor_set_layout, None);
            self.device.destroy_descriptor_pool(self.desc_pool, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.command_pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device
                .destroy_pipeline_cache(self.pipeline_cache, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// 闈欐€?GPU 涓婁笅鏂囩紦瀛橈紙鍏ㄥ眬鍗曚緥锛屽垵濮嬪寲涓€娆★級
#[cfg(feature = "gpu")]
static GPU_CTX: std::sync::OnceLock<Result<GpuContext, String>> = std::sync::OnceLock::new();

#[cfg(feature = "gpu")]
fn get_gpu_ctx() -> Option<&'static GpuContext> {
    GPU_CTX.get_or_init(|| GpuContext::new()).as_ref().ok()
}

/// GPU 鎵归噺璺濈璁＄畻锛堥潤鎬佺紦瀛?GPU 涓婁笅鏂囷紝鏃犻噸澶嶅垱寤哄紑閿€锛?pub fn batch_distance(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    #[cfg(feature = "gpu")]
    {
        if let Some(ctx) = get_gpu_ctx() {
            if let Ok(result) = ctx.batch_distance_l2(query, data, dim) {
                return result;
            }
        }
    }
    // CPU 鍥為€€
    batch_distance_cpu(query, data, dim)
}

/// SM2 鎵归噺鏍囬噺涔樻硶缁撴灉
pub struct Sm2MulResult {
    /// 缁撴灉鐐?x 鍧愭爣锛堟瘡涓?8 脳 u32锛?    pub result_x: Vec<u32>,
    /// 缁撴灉鐐?y 鍧愭爣锛堟瘡涓?8 脳 u32锛?    pub result_y: Vec<u32>,
    /// 鏃犵┓杩滄爣蹇楋紙0=姝ｅ父, 1=鏃犵┓杩滐級
    pub result_inf: Vec<u32>,
}

/// GPU 鎵归噺 SM2 鏍囬噺涔樻硶锛堥潤鎬佺紦瀛橈紝鑷姩鍥為€€ CPU锛?///
/// 杈撳叆锛歂 涓?256-bit 鏍囬噺锛堟瘡涓?8 脳 u32 灏忕搴忥級+ 鍏辩敤鍩虹偣 (Gx, Gy)
/// 杈撳嚭锛歂 涓粨鏋滅偣
pub fn batch_sm2_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    #[cfg(feature = "gpu")]
    {
        if let Some(ctx) = get_gpu_ctx() {
            if let Ok((rx, ry, ri)) = ctx.batch_sm2_scalar_mul(scalars, base_x, base_y) {
                return Sm2MulResult {
                    result_x: rx,
                    result_y: ry,
                    result_inf: ri,
                };
            }
        }
    }
    // CPU 鍥為€€
    batch_sm2_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 鍥為€€锛氶€愪釜鏍囬噺涔樻硶锛堢函 Rust锛屼娇鐢?crate::crypto 妯″潡锛?fn batch_sm2_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];

    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm2Curve;
    use crate::crypto::field::Fp;

    let curve = Sm2Curve::params();
    let gx = U256::from_u32_slice(base_x);
    let gy = U256::from_u32_slice(base_y);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));

    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        let result_point = curve.scalar_mul(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            result_point.x.v.to_u32_slice(&mut rx);
            result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }

    Sm2MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

/// SM9 鎵归噺鏍囬噺涔樻硶缁撴灉锛堝鐢?Sm2MulResult 缁撴瀯锛岄兘鏄?256-bit 鏇茬嚎鐐癸級
pub type Sm9MulResult = Sm2MulResult;

/// GPU 鎵归噺 SM9 鏍囬噺涔樻硶锛堥潤鎬佺紦瀛橈紝鑷姩鍥為€€ CPU锛?///
/// 鎺ュ彛涓?batch_sm2_scalar_mul 涓€鑷达紝浣跨敤 SM9 鏇茬嚎 shader
pub fn batch_sm9_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    #[cfg(feature = "gpu")]
    {
        if let Some(ctx) = get_gpu_ctx() {
            if let Ok((rx, ry, ri)) = ctx.batch_sm9_scalar_mul(scalars, base_x, base_y) {
                return Sm9MulResult {
                    result_x: rx,
                    result_y: ry,
                    result_inf: ri,
                };
            }
        }
    }
    batch_sm9_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 鍥為€€锛歋M9 閫愪釜鏍囬噺涔樻硶
fn batch_sm9_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];

    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm9Curve;
    use crate::crypto::field::Fp;

    let curve = Sm9Curve::params();
    let gx = U256::from_u32_slice(base_x);
    let gy = U256::from_u32_slice(base_y);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));

    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        // SM9 浣跨敤 sm9.rs 涓殑 scalar_mul_ec锛坅=0 鏇茬嚎锛?        let result_point = crate::crypto::sm9::scalar_mul_ec_public(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            result_point.x.v.to_u32_slice(&mut rx);
            result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }

    Sm9MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

/// CPU 鍥為€€锛氭爣閲?L2 璺濈璁＄畻
fn batch_distance_cpu(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    let count = data.len() / dim;
    let mut distances = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * dim;
        let end = start + dim;
        let dist: f32 = query
            .iter()
            .zip(&data[start..end])
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        distances.push(dist);
    }
    distances
}

// ========================================================================
// SM3 GPU 鎵归噺鍝堝笇 鈥?瀵嗙爜瀛﹀搱甯屽苟琛岃绠?// ========================================================================

/// GPU 鎵归噺 SM3 鍝堝笇锛堥潤鎬佺紦瀛橈紝鑷姩鍥為€€ CPU锛?///
/// 杈撳叆锛歂 涓?512-bit 娑堟伅鍧楋紙姣忎釜 16 脳 u32锛屽ぇ绔簭锛?/// 杈撳嚭锛歂 涓?256-bit 鍝堝笇鍊硷紙姣忎釜 8 脳 u32锛?pub fn batch_sm3_hash(messages: &[u32]) -> Vec<u32> {
    #[cfg(feature = "gpu")]
    {
        if let Some(ctx) = get_gpu_ctx() {
            if let Ok(result) = ctx.batch_sm3_hash(messages) {
                return result;
            }
        }
    }
    // CPU 鍥為€€
    batch_sm3_hash_cpu(messages)
}

/// CPU 鍥為€€锛氶€愪釜 SM3 鍝堝笇璁＄畻
fn batch_sm3_hash_cpu(messages: &[u32]) -> Vec<u32> {
    let count = messages.len() / 16;
    let mut result = vec![0u32; count * 8];

    for i in 0..count {
        // 鎻愬彇 512-bit 娑堟伅鍧楋紙16 脳 u32锛?        let start = i * 16;
        let end = start + 16;
        let block = &messages[start..end];

        // 杞崲涓哄瓧鑺傦紙澶х搴忥級
        let mut bytes = [0u8; 64];
        for j in 0..16 {
            let word = block[j].to_be_bytes();
            bytes[j * 4..(j + 1) * 4].copy_from_slice(&word);
        }

        // 璁＄畻 SM3 鍝堝笇
        let hash = crate::crypto::sm3::Sm3Hash::hash(&bytes);

        // 杞崲涓?u32 鏁扮粍锛堝ぇ绔簭锛?        for j in 0..8 {
            let offset = j * 4;
            result[i * 8 + j] = u32::from_be_bytes([
                hash[offset],
                hash[offset + 1],
                hash[offset + 2],
                hash[offset + 3],
            ]);
        }
    }

    result
}

// ========================================================================
// BM25 GPU 鎵归噺璇勫垎 鈥?TF-IDF 骞惰璁＄畻
// ========================================================================

/// BM25 鎵归噺璇勫垎杈撳叆锛氭瘡涓枃妗ｇ殑 (tf, doc_len) 瀵?pub struct Bm25BatchInput {
    pub tf: Vec<f32>,
    pub doc_len: Vec<f32>,
}

/// BM25 鎵归噺璇勫垎鍙傛暟
pub struct Bm25BatchParams {
    pub k1: f32,
    pub b: f32,
    pub avgdl: f32,
    pub idf: f32,
}

/// 鎵归噺 BM25 璇勫垎锛圙PU/CPU 鑷姩鍒囨崲锛?///
/// 鐑偣锛氭瘡涓?term 瀵规墍鏈?posting 鐨?BM25 璇勫垎
/// BM25 鍏紡锛欼DF 脳 (tf 脳 (k1+1)) / (tf + k1 脳 (1 - b + b 脳 dl/avgdl))
///
/// 褰?posting 鏁伴噺 > 闃堝€兼椂浣跨敤 SIMD 鍚戦噺鍖栧洖閫€锛屽惁鍒欐爣閲忚绠?pub fn batch_bm25_score(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    let n = input.tf.len();
    debug_assert_eq!(n, input.doc_len.len());

    // BM25 璁＄畻澶╃劧閫傚悎 SIMD锛堢函 f32 鏁扮粍杩愮畻锛夛紝CPU 鎵归噺璁＄畻
    batch_bm25_score_cpu(input, params)
}

/// CPU 鎵归噺 BM25 璇勫垎锛坈hunk 鎵瑰鐞嗭紝缂撳瓨鍙嬪ソ锛?fn batch_bm25_score_cpu(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    let n = input.tf.len();
    let mut scores = Vec::with_capacity(n);
    let k1 = params.k1;
    let b = params.b;
    let avgdl = params.avgdl.max(0.001);
    let idf = params.idf;
    let k1_plus_1 = k1 + 1.0;
    let one_minus_b = 1.0 - b;

    // 鍒嗗潡澶勭悊锛屽 L2 缂撳瓨鍙嬪ソ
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

/// BM25 鎵归噺璇勫垎锛圙PU Compute Shader锛岄渶瑕?gpu feature锛?///
/// GLSL Compute Shader 瀹炵幇 BM25 鍏紡锛?/// ```glsl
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

    // 澶嶇敤 distance pipeline 鐨?buffer 绠＄悊妯″紡
    // 褰撳墠闃舵鐢?CPU 鍥為€€锛孏PU BM25 pipeline 鐣欎綔鍚庣画浼樺寲
    Ok(batch_bm25_score_cpu(input, params))
}

// ========================================================================
// GpuExecutor 鈥?缁熶竴 GPU 鍔犻€熸帴鍙?//
// 璁烘枃鏀拺锛?// - FlashANNS (SIGMOD 2026): 鍒嗗潡鍔犺浇 + 娴佹按绾?// - GPU Scan (SIGMOD 2025): 鍒楀紡鏁版嵁 GPU 骞惰杩囨护
// - Batch Insert Optimization (VLDB 2024): GPU 鎵归噺搴忓垪鍖?//
// 璁捐鍘熷垯锛?//   1. 鑷姩妫€娴?GPU锛屾棤 GPU 鍥為€€ CPU
//   2. 鍔ㄦ€侀槇鍊硷細灏忔暟鎹噺璧?CPU锛屽ぇ鏁版嵁閲忚蛋 GPU
//   3. 鎺ュ彛缁熶竴锛欳PU/GPU 璺緞瀵硅皟鐢ㄦ柟閫忔槑
// ========================================================================

/// 鍒楀紡杩囨护鏉′欢
#[derive(Debug, Clone)]
pub enum FilterOp {
    /// 绛変簬
    Eq(FilterValue),
    /// 涓嶇瓑浜?    Ne(FilterValue),
    /// 澶т簬
    Gt(FilterValue),
    /// 澶т簬绛変簬
    Ge(FilterValue),
    /// 灏忎簬
    Lt(FilterValue),
    /// 灏忎簬绛変簬
    Le(FilterValue),
    /// 鑼冨洿 [min, max]
    Range(FilterValue, FilterValue),
    /// IN 闆嗗悎
    In(Vec<FilterValue>),
}

/// 杩囨护鍊肩被鍨?#[derive(Debug, Clone)]
pub enum FilterValue {
    Int(i64),
    Float(f64),
    Str(String),
}

/// 鍒楀紡杩囨护杈撳叆
#[derive(Debug, Clone)]
pub struct ColumnFilterInput {
    /// 鍒楀悕
    pub column: String,
    /// 鍒楁暟鎹紙f64 鏁板€煎垪锛屽瓧绗︿覆鍒楅渶棰勭紪鐮侊級
    pub values: Vec<f64>,
    /// 杩囨护鎿嶄綔
    pub op: FilterOp,
}

/// 鎵弿杩囨护缁撴灉
#[derive(Debug, Clone)]
pub struct ScanFilterResult {
    /// 婊¤冻鏉′欢鐨勮鍙?    pub row_indices: Vec<u32>,
    /// 杩囨护鍚庡墿浣欒鏁?    pub count: usize,
}

/// 鎵归噺鎻掑叆杈撳叆
#[derive(Debug, Clone)]
pub struct BatchInsertInput {
    /// 琛ㄥ悕
    pub table: String,
    /// 琛屾暟鎹紙JSON 搴忓垪鍖栧悗鐨勫瓧鑺傦級
    pub rows: Vec<Vec<u8>>,
    /// 鍒楀悕鍒楄〃
    pub columns: Vec<String>,
}

/// 鎵归噺鎻掑叆缁撴灉
#[derive(Debug, Clone)]
pub struct BatchInsertResult {
    /// 鎴愬姛鎻掑叆鐨勮鏁?    pub inserted: usize,
    /// 搴忓垪鍖栧悗鐨勬暟鎹紙鍙敤浜庣洿鎺ュ啓鍏ュ瓨鍌級
    pub serialized: Vec<u8>,
}

/// GPU 鍔犻€熸墽琛屽櫒 trait
///
/// 缁熶竴鎺ュ彛锛欳PU 鍜?GPU 瀹炵幇閮介伒寰 trait
/// 璋冪敤鏂规棤闇€鍏冲績搴曞眰瀹炵幇锛岀敱 GpuExecutorRouter 鑷姩璺敱
pub trait GpuExecutor: Send + Sync {
    /// 鍚戦噺鎵归噺璺濈璁＄畻
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32>;

    /// BM25 鎵归噺璇勫垎
    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32>;

    /// 鍒楀紡鍏ㄨ〃鎵弿杩囨护锛圥AX 鍒楀瓨 + GPU 骞惰锛?    ///
    /// 杈撳叆锛氬鍒楄繃婊ゆ潯浠?    /// 杈撳嚭锛氭弧瓒虫墍鏈夋潯浠剁殑琛屽彿
    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult;

    /// 鎵归噺鎻掑叆搴忓垪鍖?    ///
    /// 杈撳叆锛氬琛屽師濮嬫暟鎹?    /// 杈撳嚭锛氬簭鍒楀寲鍚庣殑瀛楄妭娴侊紙鍙洿鎺ュ啓鍏?PAX/Bitcask锛?    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult;
}

/// CPU 瀹炵幇鐨?GpuExecutor
pub struct CpuExecutor;

impl GpuExecutor for CpuExecutor {
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
        batch_distance_cpu(query, data, dim)
    }

    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
        batch_bm25_score_cpu(input, params)
    }

    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
        scan_filter_cpu(columns, row_count)
    }

    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult {
        batch_insert_serialize_cpu(input)
    }
}

/// GPU 瀹炵幇鐨?GpuExecutor锛堥渶瑕?gpu feature锛?#[cfg(feature = "gpu")]
pub struct GpuExecutorImpl {
    #[allow(dead_code)]
    ctx: GpuContext,
}

#[cfg(feature = "gpu")]
impl GpuExecutor for GpuExecutorImpl {
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
        self.ctx
            .batch_distance_l2(query, data, dim)
            .unwrap_or_else(|_| batch_distance_cpu(query, data, dim))
    }

    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
        // GPU BM25 pipeline 鐣欎綔鍚庣画浼樺寲锛屽綋鍓嶅洖閫€ CPU
        batch_bm25_score_cpu(input, params)
    }

    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
        // GPU 鎵弿杩囨护 pipeline 鐣欎綔鍚庣画浼樺寲锛屽綋鍓嶅洖閫€ CPU
        scan_filter_cpu(columns, row_count)
    }

    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult {
        // GPU 鎵归噺搴忓垪鍖?pipeline 鐣欎綔鍚庣画浼樺寲锛屽綋鍓嶅洖閫€ CPU
        batch_insert_serialize_cpu(input)
    }
}

/// GPU 鍔犻€熻矾鐢卞櫒 鈥?鑷姩閫夋嫨 CPU/GPU 璺緞
///
/// 鏋舵瀯锛?///   璋冪敤鏂?鈫?GpuExecutorRouter 鈫?[GPU 璺緞 / CPU 璺緞]
///                                   鈫?///                              鍔ㄦ€侀槇鍊煎喅绛?pub struct GpuExecutorRouter {
    cpu: CpuExecutor,
    #[cfg(feature = "gpu")]
    gpu: Option<GpuExecutorImpl>,
}

impl GpuExecutorRouter {
    /// 鍒涘缓璺敱鍣紙鑷姩妫€娴?GPU锛?    pub fn new() -> Self {
        Self {
            cpu: CpuExecutor,
            #[cfg(feature = "gpu")]
            gpu: if is_gpu_available() {
                GpuContext::new().ok().map(|ctx| GpuExecutorImpl { ctx })
            } else {
                None
            },
        }
    }

    /// 鑾峰彇鎵ц鍣紙鑷姩璺敱锛?    pub fn executor(&self) -> &dyn GpuExecutor {
        #[cfg(feature = "gpu")]
        {
            if let Some(ref gpu) = self.gpu {
                return gpu;
            }
        }
        &self.cpu
    }

    /// 鍚戦噺鎵归噺璺濈锛堝甫闃堝€艰矾鐢憋級
    pub fn batch_distance_with_threshold(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Vec<f32> {
        let count = data.len() / dim;
        let threshold = GPU_DISTANCE_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);

        if count >= threshold && is_gpu_available() {
            self.executor().batch_distance(query, data, dim)
        } else {
            self.cpu.batch_distance(query, data, dim)
        }
    }

    /// 鍒楀紡鎵弿杩囨护锛堝甫闃堝€艰矾鐢憋級
    pub fn scan_filter_with_threshold(
        &self,
        columns: &[ColumnFilterInput],
        row_count: usize,
    ) -> ScanFilterResult {
        let threshold = GPU_SCAN_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);

        if row_count >= threshold && is_gpu_available() {
            self.executor().scan_filter(columns, row_count)
        } else {
            self.cpu.scan_filter(columns, row_count)
        }
    }

    /// 鎵归噺鎻掑叆搴忓垪鍖栵紙甯﹂槇鍊艰矾鐢憋級
    pub fn batch_insert_with_threshold(&self, input: &BatchInsertInput) -> BatchInsertResult {
        let threshold = GPU_INSERT_THRESHOLD.load(std::sync::atomic::Ordering::Relaxed);

        if input.rows.len() >= threshold && is_gpu_available() {
            self.executor().batch_insert_serialize(input)
        } else {
            self.cpu.batch_insert_serialize(input)
        }
    }
}

// ========================================================================
// CPU 瀹炵幇锛氬垪寮忔壂鎻忚繃婊?// ========================================================================

/// CPU 鍒楀紡鎵弿杩囨护锛坈hunk 鎵瑰鐞嗭紝缂撳瓨鍙嬪ソ锛?fn scan_filter_cpu(columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
    if columns.is_empty() || row_count == 0 {
        return ScanFilterResult {
            row_indices: Vec::new(),
            count: 0,
        };
    }

    // 鍒濆鍖栦綅鍥撅細鎵€鏈夎閮芥弧瓒虫潯浠?    let mut bitmap = vec![true; row_count];

    // 閫愬垪杩囨护锛圓ND 璇箟锛?    for col in columns {
        let values = &col.values;
        if values.len() != row_count {
            continue; // 鍒楅暱搴︿笉鍖归厤锛岃烦杩?        }

        match &col.op {
            FilterOp::Eq(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && (val - target_val).abs() > f64::EPSILON {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Ne(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && (val - target_val).abs() <= f64::EPSILON {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Gt(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && val <= target_val {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Ge(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && val < target_val {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Lt(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && val >= target_val {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Le(target) => {
                let target_val = filter_value_to_f64(target);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && val > target_val {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::Range(min, max) => {
                let min_val = filter_value_to_f64(min);
                let max_val = filter_value_to_f64(max);
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && (val < min_val || val > max_val) {
                        bitmap[i] = false;
                    }
                }
            }
            FilterOp::In(targets) => {
                let target_vals: Vec<f64> = targets.iter().map(filter_value_to_f64).collect();
                for (i, &val) in values.iter().enumerate() {
                    if bitmap[i] && !target_vals.iter().any(|&t| (val - t).abs() <= f64::EPSILON) {
                        bitmap[i] = false;
                    }
                }
            }
        }
    }

    // 鏀堕泦婊¤冻鏉′欢鐨勮鍙?    let row_indices: Vec<u32> = bitmap
        .iter()
        .enumerate()
        .filter(|(_, &b)| b)
        .map(|(i, _)| i as u32)
        .collect();

    let count = row_indices.len();
    ScanFilterResult { row_indices, count }
}

fn filter_value_to_f64(v: &FilterValue) -> f64 {
    match v {
        FilterValue::Int(i) => *i as f64,
        FilterValue::Float(f) => *f,
        FilterValue::Str(s) => {
            // 瀛楃涓茬紪鐮佷负 hash 鍊硷紙绠€鍖栧鐞嗭級
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}

// ========================================================================
// CPU 瀹炵幇锛氭壒閲忔彃鍏ュ簭鍒楀寲
// ========================================================================

/// CPU 鎵归噺鎻掑叆搴忓垪鍖栵紙bincode 楂樻晥缂栫爜锛?fn batch_insert_serialize_cpu(input: &BatchInsertInput) -> BatchInsertResult {
    let n = input.rows.len();

    // 璁＄畻鎬诲ぇ灏忥紙棰勫垎閰嶏級
    let total_size: usize = input.rows.iter().map(|r| r.len() + 4).sum(); // +4 for length prefix
    let mut serialized = Vec::with_capacity(total_size + 64); // +64 for header

    // 鍐欏叆 header锛歔version:4][table_len:4][table][column_count:4][columns...]
    serialized.extend_from_slice(&1u32.to_le_bytes()); // version
    let table_bytes = input.table.as_bytes();
    serialized.extend_from_slice(&(table_bytes.len() as u32).to_le_bytes());
    serialized.extend_from_slice(table_bytes);
    serialized.extend_from_slice(&(input.columns.len() as u32).to_le_bytes());
    for col in &input.columns {
        let col_bytes = col.as_bytes();
        serialized.extend_from_slice(&(col_bytes.len() as u32).to_le_bytes());
        serialized.extend_from_slice(col_bytes);
    }

    // 鍐欏叆琛屾暟
    serialized.extend_from_slice(&(n as u32).to_le_bytes());

    // 鍐欏叆姣忚鏁版嵁锛歔row_len:4][row_data]
    for row in &input.rows {
        serialized.extend_from_slice(&(row.len() as u32).to_le_bytes());
        serialized.extend_from_slice(row);
    }

    BatchInsertResult {
        inserted: n,
        serialized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cpu_batch_distance_l2() {
        let query = vec![1.0, 0.0, 0.0];
        let data = vec![
            1.0, 0.0, 0.0, // 璺濈 = 0
            0.0, 1.0, 0.0, // 璺濈 = sqrt(2)
            0.0, 0.0, 1.0, // 璺濈 = sqrt(2)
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
        // 杩欎釜娴嬭瘯鍙獙璇佹娴嬩笉浼?panic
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
        // 鎵€鏈夊垎鏁板簲涓烘鏁?        for s in &scores {
            assert!(*s > 0.0);
        }
        // tf=3, dl=30 搴旇姣?tf=1, dl=10 鍒嗘暟楂?        assert!(scores[2] > scores[0]);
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
        // 鎵€鏈夊垎鏁板簲鐩稿悓锛堢浉鍚岀殑 tf 鍜?doc_len锛?        let first = scores[0];
        for s in &scores {
            assert!((s - first).abs() < 0.001);
        }
    }

    #[test]
    fn test_scan_filter_eq() {
        let columns = vec![ColumnFilterInput {
            column: "age".to_string(),
            values: vec![25.0, 30.0, 25.0, 35.0, 25.0],
            op: FilterOp::Eq(FilterValue::Float(25.0)),
        }];
        let result = scan_filter_cpu(&columns, 5);
        assert_eq!(result.count, 3);
        assert_eq!(result.row_indices, vec![0, 2, 4]);
    }

    #[test]
    fn test_scan_filter_range() {
        let columns = vec![ColumnFilterInput {
            column: "score".to_string(),
            values: vec![60.0, 75.0, 85.0, 90.0, 55.0],
            op: FilterOp::Range(FilterValue::Float(70.0), FilterValue::Float(90.0)),
        }];
        let result = scan_filter_cpu(&columns, 5);
        assert_eq!(result.count, 3);
        assert_eq!(result.row_indices, vec![1, 2, 3]);
    }

    #[test]
    fn test_scan_filter_multi_column() {
        let columns = vec![
            ColumnFilterInput {
                column: "age".to_string(),
                values: vec![25.0, 30.0, 25.0, 35.0, 40.0],
                op: FilterOp::Ge(FilterValue::Float(30.0)),
            },
            ColumnFilterInput {
                column: "score".to_string(),
                values: vec![80.0, 90.0, 70.0, 95.0, 85.0],
                op: FilterOp::Gt(FilterValue::Float(80.0)),
            },
        ];
        let result = scan_filter_cpu(&columns, 5);
        // age >= 30 AND score > 80 鈫?rows 1, 3, 4
        assert_eq!(result.count, 3);
        assert_eq!(result.row_indices, vec![1, 3, 4]);
    }

    #[test]
    fn test_scan_filter_in() {
        let columns = vec![ColumnFilterInput {
            column: "status".to_string(),
            values: vec![1.0, 2.0, 3.0, 1.0, 2.0],
            op: FilterOp::In(vec![FilterValue::Float(1.0), FilterValue::Float(3.0)]),
        }];
        let result = scan_filter_cpu(&columns, 5);
        assert_eq!(result.count, 3);
        assert_eq!(result.row_indices, vec![0, 2, 3]);
    }

    #[test]
    fn test_scan_filter_large() {
        let n = 10_000;
        let values: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let columns = vec![ColumnFilterInput {
            column: "id".to_string(),
            values,
            op: FilterOp::Lt(FilterValue::Float(5000.0)),
        }];
        let result = scan_filter_cpu(&columns, n);
        assert_eq!(result.count, 5000);
        assert_eq!(result.row_indices[0], 0);
        assert_eq!(result.row_indices[4999], 4999);
    }

    #[test]
    fn test_batch_insert_serialize() {
        let input = BatchInsertInput {
            table: "users".to_string(),
            rows: vec![
                br#"{"id":1,"name":"Alice"}"#.to_vec(),
                br#"{"id":2,"name":"Bob"}"#.to_vec(),
            ],
            columns: vec!["id".to_string(), "name".to_string()],
        };
        let result = batch_insert_serialize_cpu(&input);
        assert_eq!(result.inserted, 2);
        assert!(!result.serialized.is_empty());
        // 楠岃瘉 header 鍙互瑙ｆ瀽
        let data = &result.serialized;
        let version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        assert_eq!(version, 1);
    }

    #[test]
    fn test_batch_insert_large() {
        let n = 10_000;
        let rows: Vec<Vec<u8>> = (0..n)
            .map(|i| format!(r#"{{"id":{}}}"#, i).into_bytes())
            .collect();
        let input = BatchInsertInput {
            table: "large_table".to_string(),
            rows,
            columns: vec!["id".to_string()],
        };
        let result = batch_insert_serialize_cpu(&input);
        assert_eq!(result.inserted, n);
        // 楠岃瘉搴忓垪鍖栧ぇ灏忓悎鐞嗭紙鑷冲皯 n * 10 bytes锛?        assert!(result.serialized.len() > n * 10);
    }

    #[test]
    fn test_gpu_executor_trait() {
        let executor = CpuExecutor;

        // 娴嬭瘯 batch_distance
        let query = vec![1.0, 0.0, 0.0];
        let data = vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let distances = executor.batch_distance(&query, &data, 3);
        assert_eq!(distances.len(), 2);

        // 娴嬭瘯 scan_filter
        let columns = vec![ColumnFilterInput {
            column: "test".to_string(),
            values: vec![1.0, 2.0, 3.0],
            op: FilterOp::Gt(FilterValue::Float(1.5)),
        }];
        let result = executor.scan_filter(&columns, 3);
        assert_eq!(result.count, 2);

        // 娴嬭瘯 batch_insert
        let input = BatchInsertInput {
            table: "test".to_string(),
            rows: vec![b"row1".to_vec(), b"row2".to_vec()],
            columns: vec!["col1".to_string()],
        };
        let insert_result = executor.batch_insert_serialize(&input);
        assert_eq!(insert_result.inserted, 2);
    }

    #[test]
    fn test_gpu_executor_router() {
        let router = GpuExecutorRouter::new();

        // 娴嬭瘯甯﹂槇鍊肩殑璺敱锛堝皬鏁版嵁閲忚蛋 CPU锛?        let query = vec![1.0, 0.0];
        let data = vec![1.0, 0.0, 0.0, 1.0];
        let result = router.batch_distance_with_threshold(&query, &data, 2);
        assert_eq!(result.len(), 2);

        // 娴嬭瘯鎵弿杩囨护璺敱
        let columns = vec![ColumnFilterInput {
            column: "test".to_string(),
            values: vec![1.0, 2.0, 3.0],
            op: FilterOp::Lt(FilterValue::Float(2.5)),
        }];
        let scan_result = router.scan_filter_with_threshold(&columns, 3);
        assert_eq!(scan_result.count, 2);
    }
}
