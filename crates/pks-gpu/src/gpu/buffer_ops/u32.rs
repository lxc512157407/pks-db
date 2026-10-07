//! u32 缓冲操作（自 buffer_ops.rs 1:1 下沉）：upload_u32/download_u32。

// =============================================================================
// SAFETY 注释
// =============================================================================
// GPU 内存操作使用 Vulkan ash 绑定调用。Vulkan 规范保证：
// - device 是通过 instance.enumerate_physical_devices 合法获取的有效句柄
// - 内存分配遵守 get_buffer_memory_requirements 返回的 memoryRequirements
// - 映射的内存指针在 device.wait_idle 后访问是安全的
// - 跨线程访问需要外部同步（此处仅在单线程上下文中使用）
// =============================================================================

/// GPU Buffer 管理与命令提交辅助方法
///
/// 提供 GpuContext 的 buffer 创建/上传/下载/销毁操作
/// 以及通用的 GPU 命令录制和提交辅助方法
use crate::gpu::types::GpuContext;

#[cfg(feature = "gpu")]
use crate::gpu::buffer_pool::PooledGpuBuffer;
#[cfg(feature = "gpu")]
use crate::gpu::types::pooled_buffer_usage;
#[cfg(feature = "gpu")]
use ash::vk;
#[cfg(feature = "gpu")]
use ash::vk::Handle;

impl GpuContext {
    /// 首次上传时分配 HOST_VISIBLE|HOST_COHERENT 内存并绑定。
    pub(crate) fn upload_buffer_u32(&self, buf: vk::Buffer, data: &[u32]) -> Result<(), String> {
        let raw = buf.as_raw();
        let data_bytes = std::mem::size_of_val(data) as u64;
        // 🟠-18.143: 池化复用路径用 buffer_size map（create_buffer 时已记录容量）做轻量检查，
        // 避免 driver round-trip；首次路径仍走 get_buffer_memory_requirements。
        let existing = self.buffer_mem.read().get(&raw).copied();
        let memory = if let Some(m) = existing {
            let cap = self.buffer_size.read().get(&raw).copied().unwrap_or(0);
            if data_bytes > cap {
                return Err(format!(
                    "upload_buffer_u32 data size {} exceeds pooled buffer capacity {}",
                    data_bytes, cap
                ));
            }
            m
        } else {
            // SAFETY: buf 是本 ctx 持有的有效 vk::Buffer 句柄（create_buffer 创建且尚未销毁），取其 memoryRequirements 无副作用。
            let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
            if data_bytes > mem_reqs.size {
                return Err(format!(
                    "upload_buffer_u32 data size {} bytes exceeds buffer capacity {} bytes ({} elements)",
                    data_bytes,
                    mem_reqs.size,
                    mem_reqs.size / std::mem::size_of::<u32>() as u64
                ));
            }
            let mem_type = self
                .find_memory_type(
                    mem_reqs.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
                .ok_or("No suitable memory type")?;
            let alloc_info = vk::MemoryAllocateInfo::default()
                .allocation_size(mem_reqs.size)
                .memory_type_index(mem_type);
            // SAFETY: alloc_info 基于 buf 的 mem_reqs（data 容量边界已校验）与合法 mem_type_index；self.device 有效。
            let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
                .map_err(|e| format!("Failed to allocate memory: {}", e))?;
            // SAFETY: buf 与刚分配的 memory 同 device、类型匹配；旧路径首次绑定合法。
            unsafe {
                self.device
                    .bind_buffer_memory(buf, memory, 0)
                    .map_err(|e| format!("Failed to bind memory: {}", e))?;
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        // map + copy（已绑定内存复用，零分配）
        // SAFETY: memory 是 HOST_VISIBLE|HOST_COHERENT 合法分配，大小 mem_reqs.size >= data_bytes（data 容量已校验）；copy_nonoverlapping 写入 data.len() 个 u32（=data_bytes 字节）落在映射区内；ptr 来自成功 map_memory，随后 unmap 配对。
        unsafe {
            let ptr = self
                .device
                .map_memory(memory, 0, data_bytes, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u32, data.len());
            self.device.unmap_memory(memory);
        }
        Ok(())
    }

    /// 从 GPU buffer 下载 u32 数据
    ///
    /// 若 buffer 已 bind memory，直接 map 读取；否则分配+bind（向后兼容）。
    pub(crate) fn download_buffer_u32(
        &self,
        buf: vk::Buffer,
        count: usize,
    ) -> Result<Vec<u32>, String> {
        use ash::vk::Handle;
        let raw = buf.as_raw();
        let existing = self.buffer_mem.read().get(&raw).copied();
        let memory = if let Some(m) = existing {
            m
        } else {
            // SAFETY: buf 是本 ctx 持有的有效 vk::Buffer 句柄（create_buffer 创建且尚未销毁），取其 memoryRequirements 无副作用。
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
            // SAFETY: alloc_info 基于 buf 的 mem_reqs（data 容量边界已校验）与合法 mem_type_index；self.device 有效。
            let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
                .map_err(|e| format!("Failed to allocate memory: {}", e))?;
            // SAFETY: buf 与刚分配的 memory 同 device、类型匹配；旧路径首次绑定合法。
            unsafe {
                self.device
                    .bind_buffer_memory(buf, memory, 0)
                    .map_err(|e| format!("Failed to bind memory: {}", e))?;
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        // SAFETY: buf 有效且尚未绑定内存，取其 memoryRequirements 用于容量换算。
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        // #32 FIX: 校验 count 不超过 buffer 实际内存容量
        let max_u32_count = (mem_reqs.size / std::mem::size_of::<u32>() as u64) as usize;
        if count > max_u32_count {
            return Err(format!(
                "download_buffer_u32 count {} exceeds buffer capacity {} (size={})",
                count, max_u32_count, mem_reqs.size
            ));
        }
        // SAFETY: memory 为 HOST_VISIBLE|HOST_COHERENT 合法分配；map 范围 mem_reqs.size 覆盖 count 个 u32（count<=max_u32_count 已校验 L133）；from_raw_parts 读 count 个 u32 不越界；随后 unmap 配对。
        unsafe {
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            let result = std::slice::from_raw_parts(ptr as *const u32, count).to_vec();
            self.device.unmap_memory(memory);
            Ok(result)
        }
    }
}
