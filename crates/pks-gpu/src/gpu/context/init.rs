/// GpuContext 初始化实现 - 修复：2026-06-29 强制重新编译着色器
#[cfg(feature = "gpu")]
use ash::vk;

use super::super::types::GpuContext;

#[cfg(feature = "gpu")]
use super::pipeline::{PipelineRes, create_full_pipeline, storage_binding};

#[cfg(feature = "gpu")]
use super::super::types::EcBufferPool;

/// 基础 Vulkan 资源元组
#[cfg(feature = "gpu")]
type BaseResources = (
    vk::DescriptorSetLayout,
    vk::PipelineLayout,
    vk::Pipeline,
    vk::PipelineCache,
    vk::CommandPool,
    vk::Fence,
    vk::CommandBuffer,
    vk::DescriptorPool,
);

#[cfg(feature = "gpu")]
// =============================================================================
// SAFETY 注释
// =============================================================================
// Vulkan C 绑定资源：ash 句柄有效期内使用，drop 时等待 idle 防 use-after-free
// =============================================================================


impl GpuContext {
    /// 初始化 GPU 设备
    pub fn new() -> Result<Self, String> {
        let entry =
            // SAFETY: ash::Entry::load() 仅加载 Vulkan 动态库入口，无前置不变量，失败由 map_err 处理。
            unsafe { ash::Entry::load() }.map_err(|e| format!("Failed to load Vulkan: {}", e))?;
        let instance = Self::create_instance(&entry)?;
        // SAFETY: instance 为合法 vk::Instance 句柄，枚举物理设备无副作用。
        let physical_devices = unsafe { instance.enumerate_physical_devices() }
            .map_err(|e| format!("Failed to enumerate devices: {}", e))?;
        let (physical_device, queue_family_index) =
            Self::find_compute_queue(&instance, &physical_devices)?;
        let (device, queue) =
            Self::create_logical_device(&instance, physical_device, queue_family_index)?;
        let (
            descriptor_set_layout,
            pipeline_layout,
            pipeline,
            pipeline_cache,
            command_pool,
            fence,
            cmd_buf,
            desc_pool,
        ) = Self::create_base_resources(&device, queue_family_index)?;
        // BATCH4 处置（⚪ 设计选择，不修）：pipeline 创建失败时 fail-fast 返回 Err。
        // 原因：共 8 个 pipeline 对象（1 个基础通用 + 7 个计算专用：sm2/sm3/sm9/cos/topk/scan/reduce），
        // 全部是 GPU 上下文的核心功能。部分初始化需把每个字段改为 Option + 每次使用时检查，
        // 是重大重构且无正确性收益。调用方 `get_gpu_ctx` 已妥善处理 Err → 全局回退 CPU（见 public_api.rs:20-26 缓存 Err + fallback）。这是刻意的全有或全无设计。
        let sm2 = Self::create_sm2_pipeline(&device, pipeline_cache)?;
        let sm9 = Self::create_sm9_pipeline(&device, pipeline_cache)?;
        let sm3 = Self::create_sm3_pipeline(&device, pipeline_cache)?;
        let cos = Self::create_cosine_pipeline(&device, pipeline_cache)?;
        let topk = Self::create_topk_pipeline(&device, pipeline_cache)?;
        let scan = Self::create_scan_filter_pipeline(&device, pipeline_cache)?;
        let reduce = Self::create_reduce_pipeline(&device, pipeline_cache)?;
        Ok(Self {
            entry,
            instance,
            device,
            physical_device,
            queue,
            queue_family_index,
            descriptor_set_layout,
            pipeline_layout,
            pipeline,
            pipeline_cache,
            command_pool,
            fence,
            cmd_buf,
            desc_pool,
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
            scan_descriptor_set_layout: scan.ds_layout,
            scan_pipeline_layout: scan.pipeline_layout,
            scan_pipeline: scan.pipeline,
            scan_desc_pool: scan.desc_pool,
            reduce_descriptor_set_layout: reduce.ds_layout,
            reduce_pipeline_layout: reduce.pipeline_layout,
            reduce_pipeline: reduce.pipeline,
            reduce_desc_pool: reduce.desc_pool,
            buffer_mem: parking_lot::RwLock::new(std::collections::HashMap::new()),
            buffer_size: parking_lot::RwLock::new(std::collections::HashMap::new()),
            buffer_pool: crate::gpu::buffer_pool::VulkanBufferPool::new(),
            ec_pool: parking_lot::Mutex::new(EcBufferPool::default()),
        })
    }

    fn create_instance(entry: &ash::Entry) -> Result<ash::Instance, String> {
        let app_info = vk::ApplicationInfo::default()
            .application_name(c"pks-db")
            .api_version(vk::API_VERSION_1_0);
        let create_info = vk::InstanceCreateInfo::default().application_info(&app_info);
        // SAFETY: entry 为合法 ash::Entry；create_info 合法（含 ApplicationInfo），创建 instance 句柄。
        unsafe { entry.create_instance(&create_info, None) }
            .map_err(|e| format!("Failed to create instance: {}", e))
    }

    fn find_compute_queue(
        instance: &ash::Instance,
        physical_devices: &[vk::PhysicalDevice],
    ) -> Result<(vk::PhysicalDevice, u32), String> {
        for &pd in physical_devices {
            // SAFETY: instance 与 pd（来自 enumerate_physical_devices）均为合法句柄，查询队列族属性无副作用。
            let props = unsafe { instance.get_physical_device_queue_family_properties(pd) };
            for (i, q) in props.iter().enumerate() {
                if q.queue_flags.contains(vk::QueueFlags::COMPUTE) {
                    return Ok((pd, i as u32));
                }
            }
        }
        Err("No compute-capable device".into())
    }

    fn create_logical_device(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        queue_family_index: u32,
    ) -> Result<(ash::Device, vk::Queue), String> {
        let queue_priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&queue_priorities);
        let device_create_info =
            vk::DeviceCreateInfo::default().queue_create_infos(std::slice::from_ref(&queue_info));
        // SAFETY: instance 与 physical_device 合法；device_create_info 合法（含 queue 信息），创建逻辑设备。
        let device = unsafe { instance.create_device(physical_device, &device_create_info, None) }
            .map_err(|e| format!("Failed to create device: {}", e))?;
        // SAFETY: device 合法；get_device_queue 取已创建的队列句柄，queue_family_index 在范围内。
        let queue = unsafe { device.get_device_queue(queue_family_index, 0) };
        Ok((device, queue))
    }

    fn create_base_resources(
        device: &ash::Device,
        queue_family_index: u32,
    ) -> Result<BaseResources, String> {
        let pipeline_cache =
            // SAFETY: device 合法；默认 PipelineCacheCreateInfo 合法，创建 pipeline cache 句柄。
            unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }
                .map_err(|e| format!("Failed to create pipeline cache: {}", e))?;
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
            // SAFETY: device 合法；info 含合法 queue_family_index 与 flags，创建命令池句柄。
            unsafe { device.create_command_pool(&info, None) }
                .map_err(|e| format!("Failed to create command pool: {}", e))?
        };
        let fence = {
            let info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            // SAFETY: device 合法；info 含 SIGNALED 初始标志，创建 fence 句柄。
            unsafe { device.create_fence(&info, None) }
                .map_err(|e| format!("Failed to create fence: {}", e))?
        };
        let cmd_buf = {
            let info = vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            // SAFETY: device 合法；info 引用刚创建的 command_pool，分配 1 个 PRIMARY 命令缓冲，[0] 必然存在。
            unsafe { device.allocate_command_buffers(&info) }
                .map_err(|e| format!("Failed to allocate command buffer: {}", e))?[0]
        };
        Ok((
            l2.ds_layout,
            l2.pipeline_layout,
            l2.pipeline,
            pipeline_cache,
            command_pool,
            fence,
            cmd_buf,
            l2.desc_pool,
        ))
    }

    fn create_sm2_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[
                storage_binding(0),
                storage_binding(1),
                storage_binding(2),
                storage_binding(3),
                storage_binding(4),
                storage_binding(5),
            ],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm2_scalar_mul.spv")),
            cache,
        )
    }

    fn create_sm9_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[
                storage_binding(0),
                storage_binding(1),
                storage_binding(2),
                storage_binding(3),
                storage_binding(4),
                storage_binding(5),
            ],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm9_scalar_mul.spv")),
            cache,
        )
    }

    fn create_sm3_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1)],
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/sm3_hash.spv")),
            cache,
        )
    }

    fn create_cosine_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[storage_binding(0), storage_binding(1), storage_binding(2)],
            8,
            include_bytes!(concat!(env!("OUT_DIR"), "/distance_cosine.spv")),
            cache,
        )
    }

    fn create_topk_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[
                storage_binding(0),
                storage_binding(1),
                storage_binding(2),
                storage_binding(3),
            ],
            8,
            include_bytes!(concat!(env!("OUT_DIR"), "/topk.spv")),
            cache,
        )
    }

    fn create_scan_filter_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[
                storage_binding(0),
                storage_binding(1),
                storage_binding(2),
                storage_binding(3),
            ],
            16, // push constant: 4 × u32 (row_count, field_count, row_stride, padding)
            include_bytes!(concat!(env!("OUT_DIR"), "/scan_filter.spv")),
            cache,
        )
    }

    fn create_reduce_pipeline(
        device: &ash::Device,
        cache: vk::PipelineCache,
    ) -> Result<PipelineRes, String> {
        create_full_pipeline(
            device,
            &[
                storage_binding(0),
                storage_binding(1),
                storage_binding(2),
                storage_binding(3),
            ],
            16, // push constant: 4 × u32 (n, op, phase, padding)
            include_bytes!(concat!(env!("OUT_DIR"), "/reduce.spv")),
            cache,
        )
    }
}
