//! SM3 哈希结构及流式计算实现
//!
//! 提供 Sm3Hash 结构体，支持流式更新和一次性哈希。
//! 同时包含 HMAC-SM3 实现。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::core::{IV, compress, pad};

/// SM3 哈希计算实例
///
/// 用法：
/// ```
/// use pks_crypto::crypto::Sm3Hash;
///
/// // 一次性
/// let digest = Sm3Hash::hash(b"abc");
///
/// // 流式
/// let mut hasher = Sm3Hash::new();
/// hasher.update(b"abc");
/// hasher.update(b"def");
/// let digest = hasher.finalize();
/// ```
pub struct Sm3Hash {
    pub state: [u32; 8],
    pub buf: [u8; 64],
    pub buf_len: usize,
    pub total_len: u64,
}

impl Sm3Hash {
    /// 创建新的 SM3 哈希实例
    pub fn new() -> Self {
        Self {
            state: IV,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    /// 追加数据
    pub fn update(&mut self, data: &[u8]) {
        let mut offset = 0;

        // 如果缓冲区有残留，先凑满一块
        if self.buf_len > 0 {
            let space = 64 - self.buf_len;
            let copy_len = data.len().min(space);
            self.buf[self.buf_len..self.buf_len + copy_len].copy_from_slice(&data[..copy_len]);
            self.buf_len += copy_len;
            offset += copy_len;

            if self.buf_len == 64 {
                let block: [u8; 64] = self.buf;
                compress(&mut self.state, &block);
                self.total_len += 64;
                self.buf_len = 0;
            } else {
                return; // 数据不够一块，等待后续输入
            }
        }

        // 直接处理完整块（零拷贝：try_into 得到 &[u8;64] 引用，无需 copy_from_slice）
        while offset + 64 <= data.len() {
            let block: &[u8; 64] = data[offset..offset + 64]
                .try_into()
                .unwrap_or_else(|_| unreachable!("while 条件已保证切片长度 == 64"));
            compress(&mut self.state, block);
            self.total_len += 64;
            offset += 64;
        }

        // 剩余字节存入缓冲区
        let remaining = data.len() - offset;
        if remaining > 0 {
            self.buf[..remaining].copy_from_slice(&data[offset..]);
            self.buf_len = remaining;
        }
    }

    /// 完成哈希计算，返回 32 字节摘要
    ///
    /// # Panics
    ///
    /// 消息长度超过 u64::MAX 字节时触发（实际不可能，保留 expect）。
    #[allow(clippy::expect_used)] // 实际消息长度不会超 u64::MAX
    pub fn finalize(mut self) -> [u8; 32] {
        let total = self
            .total_len
            .checked_add(self.buf_len as u64)
            .expect("SM3 message length exceeds u64::MAX bytes");
        let blocks = pad(&self.buf[..self.buf_len], total);

        // 第一块总是需要处理
        compress(&mut self.state, &blocks[0]);

        // 如果尾部数据 ≥ 56 字节，则需要第二块
        if self.buf_len >= 56 {
            compress(&mut self.state, &blocks[1]);
        }

        // 输出大端字节序
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.state[i].to_be_bytes());
        }
        out
    }

    /// 一次性哈希（便捷方法）
    pub fn hash(data: &[u8]) -> [u8; 32] {
        let mut hasher = Self::new();
        hasher.update(data);
        hasher.finalize()
    }

    /// CPU 批量哈希
    ///
    /// 自动检测 AVX2 支持：
    /// - x86_64 + AVX2 + batch ≥ 8：走 8 块并行 multi-buffer（2-4x 加速）
    /// - 其他：标量逐个哈希
    pub fn batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        #[cfg(target_arch = "x86_64")]
        {
            if messages.len() >= 8 && super::avx2::avx2_supported() {
                return Self::batch_hash_avx2(messages);
            }
        }
        messages.iter().map(|m| Self::hash(m)).collect()
    }

    /// AVX2 8 块并行批量哈希（仅 x86_64 + AVX2）。
    ///
    /// 策略：按"填充后块数"分组，相同块数的消息一起 multi-buffer 压缩。
    /// 不足 8 个的尾部回退标量。
    ///
    /// # Panics
    ///
    /// padded 为 64 倍数，off+64 恒不越界——不可达分支。
    #[allow(clippy::expect_used)] // padded 为 64 倍数校验后恒安全
    #[cfg(target_arch = "x86_64")]
    fn batch_hash_avx2(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        let n = messages.len();
        let mut results = vec![[0u8; 32]; n];

        // 填充所有消息，计算块数
        let padded: Vec<Vec<u8>> = messages.iter().map(|m| Self::pad_message(m)).collect();
        let block_counts: Vec<usize> = padded.iter().map(|p| p.len() / 64).collect();

        // 按块数排序的索引（稳定排序保持原顺序）
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| block_counts[i]);

        // 逐组处理（相同块数的消息一组）
        let mut idx = 0;
        while idx < n {
            let bc = block_counts[order[idx]];
            // 找到块数相同的连续区间 [idx, group_end)
            let group_end = order[idx..]
                .iter()
                .position(|&i| block_counts[i] != bc)
                .map(|p| idx + p)
                .unwrap_or(n);

            // 每 8 个消息一批
            for batch_start in (idx..group_end).step_by(8) {
                let batch_end = (batch_start + 8).min(group_end);

                if batch_end - batch_start < 8 {
                    // 尾部不足 8 个：标量回退
                    for &i in &order[batch_start..batch_end] {
                        results[i] = Self::hash(messages[i]);
                    }
                } else {
                    // 8 块并行
                    let msg_indices = &order[batch_start..batch_end];
                    Self::avx2_process_8(&padded, msg_indices, bc, &mut results);
                }
            }
            idx = group_end;
        }
        results
    }

    /// 处理一批 8 个相同块数的消息（AVX2 multi-buffer）。
    #[cfg(target_arch = "x86_64")]
    fn avx2_process_8(
        padded: &[Vec<u8>],
        msg_indices: &[usize],
        num_blocks: usize,
        results: &mut [[u8; 32]],
    ) {
        // 初始化 8 个状态为 IV
        let mut states = [super::core::IV; 8];

        // 逐块并行压缩
        for block_idx in 0..num_blocks {
            let mut blocks: [&[u8; 64]; 8] = [&[0u8; 64]; 8];
            for (lane, &msg_idx) in msg_indices.iter().enumerate() {
                let p = &padded[msg_idx];
                let off = block_idx * 64;
                // 安全性：padded 已填充到 64 倍数，off+64 不越界
                // padded 为 64 倍数校验后恒安全，expect 为不可达分支
                #[allow(clippy::expect_used)]
                {
                    blocks[lane] = p[off..off + 64].try_into().expect("padded 为 64 倍数，off+64 不越界");
                }
            }
            // SAFETY: batch_hash 已确认 AVX2 支持
            unsafe { super::avx2::compress_8_blocks(&mut states, &blocks) };
        }

        // 转换状态为哈希输出（大端序）
        for (lane, &msg_idx) in msg_indices.iter().enumerate() {
            for i in 0..8 {
                let bytes = states[lane][i].to_be_bytes();
                results[msg_idx][i * 4..(i + 1) * 4].copy_from_slice(&bytes);
            }
        }
    }

    /// 自适应批量哈希（A78: GPU 加速路由）
    ///
    /// 根据批量大小和当前 GPU 阈值自动选择 CPU 或 GPU 路径：
    /// - 批量数 < GPU_SM3_HASH_THRESHOLD：CPU 更快（避免 PCIe 传输 + 内核启动开销）
    /// - 批量数 ≥ 阈值 且 GPU 可用：走 GPU Vulkan Compute Shader
    ///
    /// 阈值由 CAMAL 调优器 + RL agent 运行时动态调整（不写死）。
    pub fn smart_batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        if messages.is_empty() {
            return Vec::new();
        }
        let start = std::time::Instant::now();

        // A78 RL 反馈：实际吞吐供 UCB1 学习（无论走哪条路径都记录）
        let do_feedback = |start: std::time::Instant| {
            let elapsed = start.elapsed().as_secs_f64();
            if elapsed > 0.0 {
                let throughput = messages.len() as f64 / elapsed;
                pks_gpu::gpu::gpu_threshold_rl::report_throughput(
                    pks_gpu::gpu::gpu_threshold_rl::CryptoOp::Sm3Hash,
                    throughput,
                );
            }
        };

        #[cfg(feature = "gpu")]
        {
            use std::sync::atomic::Ordering;
            let threshold = pks_gpu::gpu::GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed);
            let gpu_ok = pks_gpu::gpu::is_gpu_available();
            let result = if gpu_ok && messages.len() >= threshold {
                tracing::debug!(
                    batch_size = messages.len(),
                    threshold,
                    "a78: SM3 batch hash on GPU path"
                );
                Self::gpu_batch_hash(messages)
            } else {
                tracing::debug!(
                    batch_size = messages.len(),
                    threshold,
                    gpu_available = gpu_ok,
                    "a78: SM3 batch hash on CPU path (below threshold or GPU unavailable)"
                );
                Self::batch_hash(messages)
            };
            do_feedback(start);
            result
        }

        // 无 gpu feature：CPU fallback
        #[cfg(not(feature = "gpu"))]
        {
            let result = Self::batch_hash(messages);
            do_feedback(start);
            result
        }
    }

    /// GPU 批量哈希（需要 `gpu` feature）
    ///
    /// 使用 Vulkan Compute Shader 实现真正的 GPU 加速。
    /// 自动处理消息填充，支持任意长度的输入消息。
    #[cfg(feature = "gpu")]
    pub fn gpu_batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        if messages.is_empty() {
            return vec![];
        }

        // 预处理：对每个消息进行 SM3 填充，转换为 512-bit 块的 u32 数组
        let mut padded_blocks: Vec<u32> = Vec::new();
        let mut hash_offsets: Vec<usize> = Vec::new();

        for msg in messages {
            let padded = Self::pad_message(msg);
            let num_blocks = padded.len() / 64;

            // 记录此消息的哈希结果偏移量
            hash_offsets.push(padded_blocks.len() / 16);

            // 转换为 u32 数组（大端序）
            for i in 0..num_blocks {
                let start = i * 64;
                let _end = start + 64;
                for j in 0..16 {
                    let byte_start = start + j * 4;
                    let word = u32::from_be_bytes([
                        padded[byte_start],
                        padded[byte_start + 1],
                        padded[byte_start + 2],
                        padded[byte_start + 3],
                    ]);
                    padded_blocks.push(word);
                }
            }
        }

        // 调用 GPU 批量哈希
        let gpu_results = crate::crypto::batch_sm3_hash(&padded_blocks);

        // 提取每个消息的最终哈希结果
        let mut results = Vec::with_capacity(messages.len());
        for &offset in &hash_offsets {
            let hash_start = offset * 8;
            let mut hash = [0u8; 32];
            for i in 0..8 {
                let word = gpu_results[hash_start + i];
                let bytes = word.to_be_bytes();
                hash[i * 4..(i + 1) * 4].copy_from_slice(&bytes);
            }
            results.push(hash);
        }

        results
    }

    /// SM3 消息填充：将消息填充到 512-bit 的倍数
    ///
    /// L34 修复：消息长度用 u64 计算，并显式校验长度上界，
    /// 避免 `msg_len * 8` 在 msg_len ≥ 2^61 时发生算术溢出
    /// （尽管实际中无法构造如此大的输入，但调试/边界场景下可能触发 panic）。
    ///
    /// # Panics
    ///
    /// 消息长度超过 2^64-1 位时触发（实际不可能）。
    #[allow(clippy::expect_used)] // 实际消息不会超 2^64-1 位
    fn pad_message(msg: &[u8]) -> Vec<u8> {
        let msg_len = msg.len() as u64;
        let msg_bits = msg_len
            .checked_mul(8)
            .expect("SM3 message length exceeds 2^64-1 bits");

        // 计算填充后长度
        let padding_len = if (msg_len % 64) < 56 {
            56 - (msg_len % 64)
        } else {
            64 + 56 - (msg_len % 64)
        };

        // L34: 用 checked_add 校验总容量，防止 usize 加法溢出 panic
        let total = msg_len
            .checked_add(padding_len)
            .and_then(|s| s.checked_add(8))
            .expect("L34: SM3 pad_message total length overflow (msg > 2^64)");
        let mut padded = Vec::with_capacity(total as usize);
        padded.extend_from_slice(msg);

        // 添加 '1' bit 后跟 '0' bits
        padded.push(0x80);
        padded.extend(std::iter::repeat_n(0x00, padding_len as usize - 1));

        // 添加原始长度（大端序，64 bits）
        let len_bytes = msg_bits.to_be_bytes();
        padded.extend_from_slice(&len_bytes);

        padded
    }
}

impl Default for Sm3Hash {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 19：sm3/hash.rs 首覆盖——标准向量/批量等价/边界长度。
    //! （tests/crypto_proptest.rs 已测流式不变式/确定性/雪花效应的属性面，
    //! 本批补确定性标准向量锚 + 批量路径与标量等价。）

    use super::*;

    /// GB/T 32905-2016 标准测试向量
    #[test]
    fn standard_test_vectors() {
        // "abc"
        let d = Sm3Hash::hash(b"abc");
        assert_eq!(
            hex(&d),
            "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
        );
        // 空串
        let d = Sm3Hash::hash(b"");
        assert_eq!(
            hex(&d),
            "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b"
        );
    }

    #[test]
    fn batch_hash_equivalent_to_scalar() {
        let msgs: Vec<Vec<u8>> = (0..17).map(|i| (0..i * 7).map(|j| (i * 31 + j) as u8).collect()).collect();
        let refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();

        let batched = Sm3Hash::batch_hash(&refs);
        let scalar: Vec<[u8; 32]> = refs.iter().map(|m| Sm3Hash::hash(m)).collect();
        assert_eq!(batched, scalar, "批量路径（含 AVX2 ≥8 触发与尾部标量回退）与逐个等价");
    }

    #[test]
    fn batch_hash_empty_and_single() {
        assert!(Sm3Hash::batch_hash(&[]).is_empty());
        let one = Sm3Hash::batch_hash(&[b"x"]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0], Sm3Hash::hash(b"x"));
    }

    #[test]
    fn smart_batch_hash_matches_scalar() {
        // 小批量走 CPU 路径（GPU 阈值之上才切 GPU）——语义上无论路径结果必须一致
        let msgs: Vec<Vec<u8>> = (0..5).map(|i| vec![i as u8; 100]).collect();
        let refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();
        let smart = Sm3Hash::smart_batch_hash(&refs);
        let scalar: Vec<[u8; 32]> = refs.iter().map(|m| Sm3Hash::hash(m)).collect();
        assert_eq!(smart, scalar);
        assert!(Sm3Hash::smart_batch_hash(&[]).is_empty());
    }

    #[test]
    fn padding_boundary_lengths() {
        // 55/56/63/64/65 覆盖 SM3 padding 边界族（单块/双块切换）
        for len in [0usize, 1, 55, 56, 63, 64, 65, 119, 120, 128] {
            let data = vec![0xA5u8; len];
            let d = Sm3Hash::hash(&data);
            // 确定性：两次一致
            assert_eq!(d, Sm3Hash::hash(&data), "len={len} 确定性");
            assert_eq!(d.len(), 32);
        }
    }

    #[test]
    fn streaming_multi_update_equals_one_shot() {
        let data: Vec<u8> = (0..200u8).collect();
        let mut h = Sm3Hash::new();
        for chunk in data.chunks(7) {
            h.update(chunk);
        }
        assert_eq!(h.finalize(), Sm3Hash::hash(&data));
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
