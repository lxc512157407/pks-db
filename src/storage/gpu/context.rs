/// GPU 设备上下文初始化与生命周期管理
///
/// 包含 GpuContext::new() 构造函数和 Drop 实现
/// 将 Vulkan pipeline 创建拆分为多个辅助函数，每个不超过 30 行
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

/// SPIR-V 着色器加载
#[cfg(feature = "gpu")]
fn load_shader_module(
    device: &ash::Device,
    spirv_bytes: &[u8],
) -> Result<vk::ShaderModule, String> {
    let words: Vec<u32> = spirv_bytes
        .chunks_exact(4)
        .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let info = vk::ShaderModuleCreateInfo::default().code(&words);
    unsafe { device.create_shader_module(&info, None) }
        .map_err(|e| format!("Failed to create shader module: {}", e))
}

/// 创建 Descriptor Set Layout
#[cfg(feature = "gpu")]
fn create_ds_layout(
    device: &ash::Device,
    bindings: &[vk::DescriptorSetLayoutBinding],
) -> Result<vk::DescriptorSetLayout, String> {
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings);
    unsafe { device.create_descriptor_set_layout(&info, None) }
        .map_err(|e| format!("Failed to create descriptor set layout: {}", e))
}

/// 创建 Pipeline Layout（带 push constant）
#[cfg(feature = "gpu")]
fn create_pipeline_layout_inner(
    device: &ash::Device,
    ds_layout: &vk::DescriptorSetLayout,
    push_size: u32,
) -> Result<vk::PipelineLayout, String> {
    let push_range = vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
        .offset(0)
        .size(push_size);
    let info = vk::PipelineLayoutCreateInfo::default()
        .set_layouts(std::slice::from_ref(ds_layout))
        .push_constant_ranges(std::slice::from_ref(&push_range));
    unsafe { device.create_pipeline_layout(&info, None) }
        .map_err(|e| format!("Failed to create pipeline layout: {}", e))
}

/// 从 shader module 创建 compute pipeline
#[cfg(feature = "gpu")]
fn create_pipeline_from_shader(
    device: &ash::Device,
    shader: vk::ShaderModule,
    pipeline_layout: vk::PipelineLayout,
    pipeline_cache: vk::PipelineCache,
) -> Result<vk::Pipeline, String> {
    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(shader)
        .name(c"main");
    let info = vk::ComputePipelineCreateInfo::default()
        .stage(stage)
        .layout(pipeline_layout);
    let pipelines =
        unsafe { device.create_compute_pipelines(pipeline_cache, &[info], None) }
            .map_err(|(_, e)| format!("Failed to create pipeline: {}", e))?;
    Ok(pipelines[0])
}

/// 创建 Descriptor Pool
#[cfg(feature = "gpu")]
fn create_desc_pool(
    device: &ash::Device,
    binding_count: u32,
) -> Result<vk::DescriptorPool, String> {
    let pool_sizes = [vk::DescriptorPoolSize::default()
        .descriptor_count(binding_count)
        .ty(vk::DescriptorType::STORAGE_BUFFER)];
    let info = vk::DescriptorPoolCreateInfo::default()
        .pool_sizes(&pool_sizes)
        .max_sets(1);
    unsafe { device.create_descriptor_pool(&info, None) }
        .map_err(|e| format!("Failed to create descriptor pool: {}", e))
}

/// Pipeline 资源集合
#[cfg(feature = "gpu")]
struct PipelineRes {
    ds_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    desc_pool: vk::DescriptorPool,
}

/// 创建完整的 compute pipeline（descriptor layout + pipeline + pool）
#[cfg(feature = "gpu")]
fn create_full_pipeline(
    device: &ash::Device,
    bindings: &[vk::DescriptorSetLayoutBinding],
    push_size: u32,
    spirv_bytes: &[u8],
    pipeline_cache: vk::PipelineCache,
) -> Result<PipelineRes, String> {
    let ds_layout = create_ds_layout(device, bindings)?;
    let pipeline_layout = create_pipeline_layout_inner(device, &ds_layout, push_size)?;
    let shader = load_shader_module(device, spirv_bytes)?;
    let pipeline = create_pipeline_from_shader(device, shader, pipeline_layout, pipeline_cache)?;
    unsafe { device.destroy_shader_module(shader, None); }
    let desc_pool = create_desc_pool(device, bindings.len() as u32)?;
    Ok(PipelineRes { ds_layout, pipeline_layout, pipeline, desc_pool })
}

/// 创建 STORAGE_BUFFER binding
#[cfg(feature = "gpu")]
fn storage_binding(binding: u32) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 初始化 GPU 设备
    pub fn new() -> Result<Self, String> {
        let entry = unsafe { ash::Entry::load() }
            .map_err(|e| format!("Failed to load Vulkan: {}", e))?;
        let instance = Self::create_instance(&entry)?;
        let physical_devices = unsafe { instance.enumerate_physical_devices() }
            .map_err(|e| format!("Failed to enumerate devices: {}", e))?;
        let (physical_device, queue_family_index) =
            Self::find_compute_queue(&instance, &physical_devices)?;
        let (device, queue) =
            Self::create_logical_device(&instance, physical_device, queue_family_index)?;
        let (descriptor_set_layout, pipeline_layout, pipeline, pipeline_cache, command_pool, fence, cmd_buf, desc_pool) =
            Self::create_base_resources(&device, queue_family_index)?;
        let sm2 = Self::create_sm2_pipeline(&device, pipeline_cache)?;
        let sm9 = Self::create_sm9_pipeline(&device, pipeline_cache)?;
        let sm3 = Self::create_sm3_pipeline(&device, pipeline_cache)?;
        let cos = Self::create_cosine_pipeline(&device, pipeline_cache)?;
        let topk = Self::create_topk_pipeline(&device, pipeline_cache)?;
        Ok(Self {
            entry, instance, device, physical_device, queue,
            queue_family_index, descriptor_set_layout, pipeline_layout,
            pipeline, pipeline_cache, command_pool, fence, cmd_buf, desc_pool,
            sm2_descriptor_set_layout: sm2.ds_layout,
            sm2_pipeline_layout: sm2.pipeline_layout,
            sm2_pipeline: sm2.pipeline,
            sm2_desc_pool: sm2.desc_pool,
            sm9_descriptor_set_layout: sm9.ds_layout,
            sm9_pipeline_layout: sm9.pipeline_layout,
            sm9_pipeline: sm9.pipeline,
            sm9_desc_pool: sm9.desc_pool,
            sm3_descriptor_set_layout: sm3.ds_layout,
            sm3_pipeline_layout: sm3.pipeline_layout,
            sm3_pipeline: sm3.pipeline,
            sm3_desc_pool: sm3.desc_pool,
            cos_descriptor_set_layout: cos.ds_layout,
            cos_pipeline_layout: cos.pipeline_layout,
            cos_pipeline: cos.pipeline,
            cos_desc_pool: cos.desc_pool,
            topk_descriptor_set_layout: topk.ds_layout,
            topk_pipeline_layout: topk.pipeline_layout,
            topk_pipeline: topk.pipeline,
            topk_desc_pool: topk.desc_pool,
            buffer_mem: std::sync::RwLock::new(std::collections::HashMap::new()),
        })
    }

    /// 创建 Vulkan Instance
    fn create_instance(entry: &ash::Entry) -> Result<ash::Instance, String> {
        let app_info = vk::ApplicationInfo::default()
            .application_name(c"pks-db")
            .api_version(vk::API_VERSION_1_0);
        let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
        unsafe { entry.create_instance(&create_info, None) }
            .map_err(|e| format!("Failed to create instance: {}", e))
    }

    /// 查找支持 Compute 的设备
    fn find_compute_queue(
        instance: &ash::Instance,
        physical_devices: &[vk::PhysicalDevice],
    ) -> Result<(vk::PhysicalDevice, u32), String> {
        for &pd in physical_devices {
            let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
            for (i, q) in props.iter().enumerate() {
                if q.queue_flags.contains(vk::QueueFlags::COMPUTE) {
                    return Ok((pd, i as u32));
                }
            }
        }
        Err("No compute-capable device".into())
    }

    /// 创建逻辑设备和队列
    fn create_logical_device(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        queue_family_index: u32,
    ) -> Result<(ash::Device, vk::Queue), String> {
        let queue_priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&queue_priorities);
        let device_create_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info));
        let device = unsafe { instance.create_device(physical_device, &device_create_info, None) }
            .map_err(|e| format!("Failed to create device: {}", e))?;
        let queue = unsafe { device.get_device_queue(queue_family_index, 0) };
        Ok((device, queue))
    }

    /// 创建基础资源（L2 distance pipeline + command pool + fence + descriptor pool）
    fn create_base_resources(
        device: &ash::Device,
        queue_family_index: u32,
    ) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout, vk::Pipeline, vk::PipelineCache, vk::CommandPool, vk::Fence, vk::CommandBuffer, vk::DescriptorPool), String> {
        let pipeline_cache = unsafe {
            device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)
        }.map_err(|e| format!("Failed to create pipeline cache: {}", e))?;
        let l2 = create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1), storage_binding(2)],
            8,
            include_bytes!(concat!(env!("OUT_DIR"), "/distance_l2.spv")),
            pipeline_cache,
        )?;
        let command_pool = {
            let info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(queue_family_index)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            unsafe { device.create_command_pool(&info, None) }
                .map_err(|e| format!("Failed to create command pool: {}", e))?
        };
        let fence = {
            let info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            unsafe { device.create_fence(&info, None) }
                .map_err(|e| format!("Failed to create fence: {}", e))?
        };
        let cmd_buf = {
            let info = vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            unsafe { device.allocate_command_buffers(&info) }
                .map_err(|e| format!("Failed to allocate command buffer: {}", e))?[0]
        };
        Ok((l2.ds_layout, l2.pipeline_layout, l2.pipeline, pipeline_cache, command_pool, fence, cmd_buf, l2.desc_pool))
    }

    /// 创建 SM2 标量乘法 pipeline（6 binding）
    fn create_sm2_pipeline(device: &ash::Device, cache: vk::PipelineCache) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1), storage_binding(2),
              storage_binding(3), storage_binding(4), storage_binding(5)],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm2_scalar_mul.spv")),
            cache,
        )
    }

    /// 创建 SM9 标量乘法 pipeline（6 binding）
    fn create_sm9_pipeline(device: &ash::Device, cache: vk::PipelineCache) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1), storage_binding(2),
              storage_binding(3), storage_binding(4), storage_binding(5)],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm9_scalar_mul.spv")),
            cache,
        )
    }

    /// 创建 SM3 哈希 pipeline（2 binding）
    fn create_sm3_pipeline(device: &ash::Device, cache: vk::PipelineCache) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1)],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm3_hash.spv")),
            cache,
        )
    }

    /// 创建余弦距离 pipeline（3 binding）
    fn create_cosine_pipeline(device: &ash::Device, cache: vk::PipelineCache) -> Result<PipelineRes, String> {
        create_full_pipeline(device, &[storage_binding(0), storage_binding(1), storage_binding(2)],
            8, include_bytes!(concat!(env!("OUT_DIR"), "/distance_cosine.spv")), cache)
    }

    /// 创建 TOP-K pipeline（4 binding）
    fn create_topk_pipeline(device: &ash::Device, cache: vk::PipelineCache) -> Result<PipelineRes, String> {
        create_full_pipeline(device, &[storage_binding(0), storage_binding(1), storage_binding(2), storage_binding(3)],
            8, include_bytes!(concat!(env!("OUT_DIR"), "/topk.spv")), cache)
    }
}
