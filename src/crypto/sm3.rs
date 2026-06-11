/// SM3 密码杂凑算法 — GB/T 32905-2016
///
/// 纯 Rust 实现，零外部依赖。
/// 256 位输出，与 SHA-256 同族但常数、布尔函数、置换函数不同。
///
/// 参考：国家密码管理局发布的 SM3 标准文档。

// ────────────────────── 常量 ──────────────────────

const IV: [u32; 8] = [
    0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d, 0xb0fb0e4e,
];

/// T 常量：T_j = 79cc4519 (0≤j≤15), 7a879d8a (16≤j≤63)
#[inline(always)]
const fn t_j(j: usize) -> u32 {
    if j < 16 {
        0x79cc4519
    } else {
        0x7a879d8a
    }
}

// ────────────────────── 工具函数 ──────────────────────

/// 循环左移
#[inline(always)]
const fn rotl32(x: u32, n: u32) -> u32 {
    if n == 0 {
        x
    } else {
        (x << n) | (x >> (32 - n))
    }
}

/// FF 布尔函数
#[inline(always)]
fn ff(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (x & z) | (y & z)
    }
}

/// GG 布尔函数
#[inline(always)]
fn gg(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (!x & z)
    }
}

/// P0 置换
#[inline(always)]
const fn p0(x: u32) -> u32 {
    x ^ rotl32(x, 9) ^ rotl32(x, 17)
}

/// P1 置换
#[inline(always)]
const fn p1(x: u32) -> u32 {
    x ^ rotl32(x, 15) ^ rotl32(x, 23)
}

// ────────────────────── 压缩函数 ──────────────────────

/// 对单个 512 位（64 字节）消息块执行 CF 压缩
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    // ---- 消息扩展 ----
    let mut w = [0u32; 68];
    let mut w1 = [0u32; 64];

    // W0..W15：从大端字节序解包
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    // W16..W67
    for j in 16..68 {
        w[j] = p1(w[j - 16] ^ w[j - 9] ^ rotl32(w[j - 3], 15)) ^ rotl32(w[j - 13], 7) ^ w[j - 6];
    }
    // W'0..W'63
    for j in 0..64 {
        w1[j] = w[j] ^ w[j + 4];
    }

    // ---- 压缩迭代 ----
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for j in 0..64 {
        let t = t_j(j);
        let ss1 = rotl32(
            rotl32(a, 12)
                .wrapping_add(e)
                .wrapping_add(rotl32(t, j as u32 % 32)),
            7,
        );
        let ss2 = ss1 ^ rotl32(a, 12);
        let tt1 = ff(a, b, c, j)
            .wrapping_add(d)
            .wrapping_add(ss2)
            .wrapping_add(w1[j]);
        let tt2 = gg(e, f, g, j)
            .wrapping_add(h)
            .wrapping_add(ss1)
            .wrapping_add(w[j]);
        d = c;
        c = rotl32(b, 9);
        b = a;
        a = tt1;
        h = g;
        g = rotl32(f, 19);
        f = e;
        e = p0(tt2);
    }

    state[0] ^= a;
    state[1] ^= b;
    state[2] ^= c;
    state[3] ^= d;
    state[4] ^= e;
    state[5] ^= f;
    state[6] ^= g;
    state[7] ^= h;
}

// ────────────────────── 消息填充 ──────────────────────

/// 对尾部缓冲区进行 SM3 填充，返回若干完整的 64 字节块。
///
/// `total_len` 是已处理 + 缓冲区的总字节数（用于计算 64 位长度字段）。
fn pad(tail: &[u8], total_len: u64) -> [[u8; 64]; 2] {
    let mut blocks = [[0u8; 64]; 2];

    // 复制尾部数据
    let tail_len = tail.len();
    for i in 0..tail_len {
        blocks[0][i] = tail[i];
    }
    // 追加 0x80（1 bit）
    blocks[0][tail_len] = 0x80;

    // 64 位大端长度（bit 数）
    let bit_len = total_len * 8;
    let len_bytes = bit_len.to_be_bytes();

    if tail_len < 56 {
        // 单块足够
        for i in 0..8 {
            blocks[0][56 + i] = len_bytes[i];
        }
        // 第二块清零（不会被使用）
    } else {
        // 需要两块：第二块末尾放长度
        for i in 0..8 {
            blocks[1][56 + i] = len_bytes[i];
        }
    }

    blocks
}

// ────────────────────── Sm3Hash 主结构 ──────────────────────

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
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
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
            
            // 记录此消息的哈希结果偏移量（每个消息可能产生多个块，但只取最后一个哈希）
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

        // 提取每个消息的最终哈希结果（取最后一个块的哈希）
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
        for _ in 1..padding_len {
            padded.push(0x00);
        }
        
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

// ────────────────────── 测试 ──────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// 辅助：将字节数组格式化为十六进制字符串
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    #[test]
    fn test_sm3_abc() {
        // GB/T 32905-2016 测试向量 1
        let digest = Sm3Hash::hash(b"abc");
        assert_eq!(
            hex(&digest),
            "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
        );
    }

    #[test]
    fn test_sm3_abcd_x16() {
        // GB/T 32905-2016 测试向量 2："abcd" repeated 16 times = 64 bytes
        let data: Vec<u8> = b"abcd".iter().copied().cycle().take(64).collect();
        let digest = Sm3Hash::hash(&data);
        assert_eq!(
            hex(&digest),
            "debe9ff92275b8a138604889c18e5a4d6fdb70e5387e5765293dcba39c0c5732"
        );
    }

    #[test]
    fn test_sm3_empty() {
        // 空消息的 SM3 哈希（已知值）
        let digest = Sm3Hash::hash(b"");
        assert_eq!(
            hex(&digest),
            "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b"
        );
    }

    #[test]
    fn test_sm3_streaming() {
        // 流式更新应与一次性哈希结果一致
        let one_shot = Sm3Hash::hash(b"abc");

        let mut hasher = Sm3Hash::new();
        hasher.update(b"a");
        hasher.update(b"b");
        hasher.update(b"c");
        let stream = hasher.finalize();

        assert_eq!(one_shot, stream);
    }

    #[test]
    fn test_sm3_streaming_cross_block() {
        // 跨块更新：第一个 update 超过 64 字节
        let long_data: Vec<u8> = b"abcdefghijklmnopqrstuvwxyz0123456789"
            .iter()
            .copied()
            .cycle()
            .take(200)
            .collect();

        let one_shot = Sm3Hash::hash(&long_data);

        let mut hasher = Sm3Hash::new();
        hasher.update(&long_data[..100]);
        hasher.update(&long_data[100..]);
        let stream = hasher.finalize();

        assert_eq!(one_shot, stream);
    }

    #[test]
    fn test_batch_hash() {
        let msgs: Vec<&[u8]> = vec![b"abc", b"def", b"ghi"];
        let batch = Sm3Hash::batch_hash(&msgs);
        assert_eq!(batch.len(), 3);
        for (i, msg) in msgs.iter().enumerate() {
            assert_eq!(batch[i], Sm3Hash::hash(msg));
        }
    }

    #[test]
    fn test_hmac_sm3_basic() {
        // RFC 4231 风格基本测试（使用 SM3 替代 HMAC-SHA-256）
        let key = b"key";
        let data = b"Hello, HMAC-SM3!";
        let mac = hmac_sm3(key, data);

        // 验证非零输出
        assert_ne!(mac, [0u8; 32]);

        // 验证确定性
        assert_eq!(mac, hmac_sm3(key, data));
    }

    #[test]
    fn test_hmac_sm3_long_key() {
        // key 长度 > BLOCK_SIZE 时应先哈希
        let key = vec![0x0bu8; 100];
        let data = b"Hi There";
        let mac = hmac_sm3(&key, data);
        assert_ne!(mac, [0u8; 32]);
    }

    #[test]
    fn test_default_trait() {
        let h1 = Sm3Hash::new();
        let h2 = Sm3Hash::default();
        assert_eq!(h1.finalize(), h2.finalize());
    }
}
