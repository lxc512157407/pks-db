/// Vulkan pipeline 创建辅助函数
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
    // SAFETY: device 合法；info 含合法 SPIR-V 字序列（已按 4 字节对齐转 u32），创建 shader module 句柄。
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
    // SAFETY: device 合法；info 含合法 bindings 切片，创建 descriptor set layout 句柄。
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
    // SAFETY: device 合法；info 含合法 set_layouts 与 push_constant_ranges，创建 pipeline layout 句柄。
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
    // SAFETY: device/pipeline_cache 合法；info 引用已创建的 shader module 与 pipeline layout，创建 compute pipeline；pipelines[0] 必然存在。
    let pipelines = unsafe { device.create_compute_pipelines(pipeline_cache, &[info], None) }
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
    // SAFETY: device 合法；info 含合法 pool_sizes 与 max_sets，创建 descriptor pool 句柄。
    unsafe { device.create_descriptor_pool(&info, None) }
        .map_err(|e| format!("Failed to create descriptor pool: {}", e))
}

/// Pipeline 资源集合
#[cfg(feature = "gpu")]
pub(crate) struct PipelineRes {
    pub(crate) ds_layout: vk::DescriptorSetLayout,
    pub(crate) pipeline_layout: vk::PipelineLayout,
    pub(crate) pipeline: vk::Pipeline,
    pub(crate) desc_pool: vk::DescriptorPool,
}

/// 创建完整的 compute pipeline
#[cfg(feature = "gpu")]
pub(crate) fn create_full_pipeline(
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
    // SAFETY: shader 为刚创建的 module 且尚未被其他 pipeline 引用（pipeline 已造好，module 可立即销毁）。
    unsafe {
        device.destroy_shader_module(shader, None);
    }
    let desc_pool = create_desc_pool(device, bindings.len() as u32)?;
    Ok(PipelineRes {
        ds_layout,
        pipeline_layout,
        pipeline,
        desc_pool,
    })
}

/// 创建 STORAGE_BUFFER binding
#[cfg(feature = "gpu")]
pub(crate) fn storage_binding(binding: u32) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
}
