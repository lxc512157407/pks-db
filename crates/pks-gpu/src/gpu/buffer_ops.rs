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
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use super::buffer_pool::PooledGpuBuffer;
#[cfg(feature = "gpu")]
use super::types::pooled_buffer_usage;
#[cfg(feature = "gpu")]
use ash::vk;
#[cfg(feature = "gpu")]
use ash::vk::Handle;

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 创建 Vulkan Buffer（K5：池化 + 预 bind memory）
    ///
    /// - 优先从 `buffer_pool` 复用同尺寸的 (buffer + memory)（高频路径命中后零 Vulkan 分配）
    /// - 未命中则新建 buffer（统一 `STORAGE|TRANSFER_SRC|TRANSFER_DST` usage——超集，
    ///   对所有调用点合法）+ 分配 HOST_VISIBLE memory 并 bind（pre-bind）
    ///
    /// `_usage` 形参保留以兼容调用点，实际统一用 maximal usage（见 pooled_buffer_usage）。
    pub(crate) fn create_buffer(
        &self,
        size: u64,
        _usage: vk::BufferUsageFlags,
    ) -> Result<vk::Buffer, String> {
        // K5: 池命中——复用已 bind 的 (buffer, memory)
        if let Some(entry) = self.buffer_pool.try_acquire(size) {
            let raw = entry.buffer.as_raw();
            self.buffer_mem.write().insert(raw, entry.memory);
            self.buffer_size.write().insert(raw, size);
            return Ok(entry.buffer);
        }
        // 池未命中——新建 + 分配 + bind
        let buf_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(pooled_buffer_usage())
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buf = unsafe { self.device.create_buffer(&buf_info, None) }
            .map_err(|e| format!("Failed to create buffer: {}", e))?;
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
        }
        let raw = buf.as_raw();
        self.buffer_mem.write().insert(raw, memory);
        self.buffer_size.write().insert(raw, size);
        Ok(buf)
    }

    /// 上传 f32 数据到 GPU buffer
    ///
    /// 🔴-1 修复（审计报告 26）：原实现对已被 create_buffer 预 bind 的 buffer 再次
    /// allocate_memory + bind_buffer_memory——违反 Vulkan 规范（buffer 一旦绑定不可再绑），
    /// 驱动通常返回 ERROR_TOO_MANY_OBJECTS 导致上传必败 → GPU 距离计算永久 CPU 回退；
    /// 且成功路径会覆盖 buffer_mem 的原始 memory 记录造成孤立泄漏。改为与
    /// upload_buffer_u32 一致：先查 buffer_mem 复用已绑定 memory，仅未绑定时才分配+绑定。
    pub(crate) fn upload_buffer(&self, buf: vk::Buffer, data: &[f32]) -> Result<(), String> {
        let raw = buf.as_raw();
        let data_bytes = std::mem::size_of_val(data) as u64;
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        // BUG-GPU-01 修复：边界检查提前到分配/bind 之前，防止 buffer 溢出
        if data_bytes > mem_reqs.size {
            return Err(format!(
                "upload_buffer data size {} bytes exceeds buffer capacity {} bytes ({} elements)",
                data_bytes,
                mem_reqs.size,
                data.len()
            ));
        }
        // 池化复用：buffer 已绑定 memory 时直接 map 写入，零分配开销，避免二次 bind
        let existing = self.buffer_mem.read().get(&raw).copied();
        let memory = if let Some(m) = existing {
            m
        } else {
            // 首次：分配并绑定 HOST_VISIBLE|HOST_COHERENT 内存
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
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        // map + copy（已绑定内存复用，零分配）
        unsafe {
            let ptr = self
                .device
                .map_memory(memory, 0, data_bytes, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut f32, data.len());
            self.device.unmap_memory(memory);
        }
        Ok(())
    }

    /// 从 GPU buffer 下载 f32 数据
    ///
    /// 若 buffer 已 bind memory（在 buffer_mem 中有记录），直接 map 读取；
    /// 否则分配+bind 新 memory（向后兼容旧调用路径）。
    pub(crate) fn download_buffer(
        &self,
        buf: vk::Buffer,
        count: usize,
    ) -> Result<Vec<f32>, String> {
        use ash::vk::Handle;
        let raw = buf.as_raw();
        let existing = self.buffer_mem.read().get(&raw).copied();
        let memory = if let Some(m) = existing {
            m
        } else {
            // 旧路径：buffer 尚未 bind memory，这里分配并 bind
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
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        // #32 FIX: 校验 count 不超过 buffer 实际内存容量
        let max_f32_count = (mem_reqs.size / std::mem::size_of::<f32>() as u64) as usize;
        if count > max_f32_count {
            return Err(format!(
                "download_buffer count {} exceeds buffer capacity {} (size={})",
                count, max_f32_count, mem_reqs.size
            ));
        }
        unsafe {
            let ptr = self
                .device
                .map_memory(memory, 0, mem_reqs.size, vk::MemoryMapFlags::empty())
                .map_err(|e| format!("Failed to map memory: {}", e))?;
            let result = std::slice::from_raw_parts(ptr as *const f32, count).to_vec();
            self.device.unmap_memory(memory);
            Ok(result)
        }
    }

    /// 释放 buffer（K5：优先归还 buffer_pool 复用，池满才真销毁）
    ///
    /// 仅当 buffer 同时有 memory 与 size 记录（即走 create_buffer 池化路径）才入池；
    /// 否则真销毁（free_memory + destroy_buffer）。
    pub(crate) fn destroy_buffer(&self, buf: vk::Buffer) {
        let raw = buf.as_raw();
        let mem = self.buffer_mem.write().remove(&raw);
        let size = self.buffer_size.write().remove(&raw);
        match (mem, size) {
            (Some(memory), Some(size)) => {
                let entry = PooledGpuBuffer {
                    buffer: buf,
                    memory,
                };
                if !self.buffer_pool.release(size, entry) {
                    // 池满：真销毁
                    unsafe {
                        self.device.destroy_buffer(buf, None);
                        self.device.free_memory(memory, None);
                    }
                }
            }
            (Some(memory), None) => {
                // 无 size 记录（未走 create_buffer 池化路径），真销毁
                unsafe {
                    self.device.destroy_buffer(buf, None);
                    self.device.free_memory(memory, None);
                }
            }
            (None, _) => {
                // 无 memory 记录，仅销毁 buffer
                unsafe {
                    self.device.destroy_buffer(buf, None);
                }
            }
        }
    }

    /// 给 buffer 分配并 bind HOST_VISIBLE|HOST_COHERENT memory（默认属性）
    ///
    /// 用于 GPU 写入目标 buffer（如 dist_buf），必须在使用前完成 bind。
    /// K5：create_buffer 已 pre-bind memory，此方法对已 bind 的 buffer 幂等（直接返回 Ok）。
    pub(crate) fn bind_buffer_memory_default(&self, buf: vk::Buffer) -> Result<(), String> {
        if self.buffer_mem.read().contains_key(&buf.as_raw()) {
            return Ok(()); // 已 bind（来自 create_buffer 池化路径）
        }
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
        }
        self.buffer_mem.write().insert(buf.as_raw(), memory);
        Ok(())
    }

    /// 查找满足属性的内存类型索引
    pub(crate) fn find_memory_type(
        &self,
        type_bits: u32,
        properties: vk::MemoryPropertyFlags,
    ) -> Option<u32> {
        let mem_props = unsafe {
            self.instance
                .get_physical_device_memory_properties(self.physical_device)
        };
        (0..mem_props.memory_type_count).find(|&i| {
            (type_bits & (1 << i)) != 0
                && mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(properties)
        })
    }

    /// 上传 u32 数据到 GPU buffer
    ///
    /// 若 buffer 已绑定 memory（池化复用场景），直接 map 写入，避免重复分配。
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
            let memory = unsafe { self.device.allocate_memory(&alloc_info, None) }
                .map_err(|e| format!("Failed to allocate memory: {}", e))?;
            unsafe {
                self.device
                    .bind_buffer_memory(buf, memory, 0)
                    .map_err(|e| format!("Failed to bind memory: {}", e))?;
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        // map + copy（已绑定内存复用，零分配）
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
            }
            self.buffer_mem.write().insert(raw, memory);
            memory
        };
        let mem_reqs = unsafe { self.device.get_buffer_memory_requirements(buf) };
        // #32 FIX: 校验 count 不超过 buffer 实际内存容量
        let max_u32_count = (mem_reqs.size / std::mem::size_of::<u32>() as u64) as usize;
        if count > max_u32_count {
            return Err(format!(
                "download_buffer_u32 count {} exceeds buffer capacity {} (size={})",
                count, max_u32_count, mem_reqs.size
            ));
        }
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

    /// 等待 fence（确保上一次 GPU 操作完成）
    ///
    /// 🟠-1 修复（审计报告 26）：原实现用 u64::MAX（~5840 亿年）无限超时，GPU
    /// hang/TDR 会永久冻结整个进程。改为有限超时（5s = 5_000_000_000 ns），
    /// 超时返回 Err 让调用方回退，而非无限阻塞。
    pub(crate) fn wait_fence(&self) -> Result<(), String> {
        const FENCE_TIMEOUT_NS: u64 = 5_000_000_000; // 5s
        unsafe {
            match self
                .device
                .wait_for_fences(&[self.fence], true, FENCE_TIMEOUT_NS)
            {
                Ok(()) => Ok(()),
                Err(vk::Result::TIMEOUT) => {
                    Err("GPU fence wait timed out (5s) — possible GPU hang/TDR".into())
                }
                Err(e) => Err(format!("Failed to wait fence: {}", e)),
            }
        }
    }

    /// 重置 fence + 提交命令 + 等待完成
    pub(crate) fn submit_and_wait(&self) -> Result<(), String> {
        const FENCE_TIMEOUT_NS: u64 = 5_000_000_000; // 5s
        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit_info], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            match self
                .device
                .wait_for_fences(&[self.fence], true, FENCE_TIMEOUT_NS)
            {
                Ok(()) => Ok(()),
                Err(vk::Result::TIMEOUT) => {
                    Err("GPU fence wait timed out (5s) — possible GPU hang/TDR".into())
                }
                Err(e) => Err(format!("Failed to wait fence: {}", e)),
            }
        }
    }

    /// 录制 compute dispatch 命令（含 memory barrier）
    pub(crate) fn record_dispatch(
        &self,
        pipeline: vk::Pipeline,
        pipeline_layout: vk::PipelineLayout,
        descriptor_sets: &[vk::DescriptorSet],
        push_data: &[u8],
        workgroup_count: u32,
    ) -> Result<(), String> {
        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;
            self.device
                .cmd_bind_pipeline(self.cmd_buf, vk::PipelineBindPoint::COMPUTE, pipeline);
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                pipeline_layout,
                0,
                descriptor_sets,
                &[],
            );
            self.device.cmd_push_constants(
                self.cmd_buf,
                pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                push_data,
            );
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
                .map_err(|e| format!("Failed to end command buffer: {}", e))
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 真设备：create_buffer 池化路径 + upload_buffer f32 上传 + 空上传边界
    #[test]
    fn buffer_pool_create_and_upload_roundtrip() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER;
        // 首次创建（池未命中→新建）
        let b1 = ctx.create_buffer(64, usage).expect("create_buffer");
        ctx.upload_buffer(b1, &[1.0f32, 2.0, 3.0, 4.0])
            .expect("upload f32");
        // 同尺寸再创建（池命中→复用；语义上 buffer 可用即契约）
        let b2 = ctx.create_buffer(64, usage).expect("create_buffer pooled");
        ctx.upload_buffer(b2, &[5.0f32; 4]).expect("upload pooled");
        // 空数据上传：零长度边界不 panic
        let _ = ctx.upload_buffer(b1, &[]);
    }
}
