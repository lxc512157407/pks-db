//! SM3 哈希结构及流式计算实现
//!
//! 提供 Sm3Hash 结构体，支持流式更新和一次性哈希。
//! 同时包含 HMAC-SM3 实现。

use super::core::{compress, pad, IV};

/// SM3 哈希计算实例
///
/// 用法：
/// ```
/// use pks_db::crypto::sm3::Sm3Hash;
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
    pub(crate) state: [u32; 8],
    pub(crate) buf: [u8; 64],
    pub(crate) buf_len: usize,
    pub(crate) total_len: u64,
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

        // 直接处理完整块
        while offset + 64 <= data.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            compress(&mut self.state, &block);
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
    pub fn finalize(mut self) -> [u8; 32] {
        let total = self.total_len + self.buf_len as u64;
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
    pub fn batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        messages.iter().map(|m| Self::hash(m)).collect()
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
        let gpu_results = crate::storage::gpu::batch_sm3_hash(&padded_blocks);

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
    fn pad_message(msg: &[u8]) -> Vec<u8> {
        let msg_len = msg.len() as u64;
        let msg_bits = msg_len * 8;

        // 计算填充后长度
        let padding_len = if (msg_len % 64) < 56 {
            56 - (msg_len % 64)
        } else {
            64 + 56 - (msg_len % 64)
        };

        let mut padded = Vec::with_capacity((msg_len + padding_len + 8) as usize);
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

// ────────────────────── HMAC-SM3 ──────────────────────

/// HMAC-SM3 (RFC 2104)
///
/// 使用 SM3 作为底层杂凑函数的 HMAC。
/// 块大小 = 64 字节，输出 = 32 字节。
pub fn hmac_sm3(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;

    // 步骤 1：如果 key 长度 > 块大小，先哈希；否则右补零
    let mut k0 = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sm3Hash::hash(key);
        k0[..32].copy_from_slice(&hashed);
    } else {
        k0[..key.len()].copy_from_slice(key);
    }

    // 步骤 2：计算 ipad 和 opad
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k0[i];
        opad[i] ^= k0[i];
    }

    // 步骤 3：H(K0 ⊕ ipad || data)
    let mut inner = Sm3Hash::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    // 步骤 4：H(K0 ⊕ opad || inner_hash)
    let mut outer = Sm3Hash::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finalize()
}
