//! SM3 核心算法：常量、工具函数、压缩函数、消息填充
//!
//! SM3 密码杂凑算法 — GB/T 32905-2016
//! 256 位输出，与 SHA-256 同族但常数、布尔函数、置换函数不同。
//!
//! 实现成熟度: [Full]

// ────────────────────── 常量 ──────────────────────

/// 初始向量 IV
pub(crate) const IV: [u32; 8] = [
    0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d, 0xb0fb0e4e,
];

/// T 常量：T_j = 79cc4519 (0≤j≤15), 7a879d8a (16≤j≤63)
#[inline(always)]
pub(crate) const fn t_j(j: usize) -> u32 {
    if j < 16 {
        0x79cc4519
    } else {
        0x7a879d8a
    }
}

// ────────────────────── 工具函数 ──────────────────────

/// 循环左移
#[inline(always)]
pub(crate) const fn rotl32(x: u32, n: u32) -> u32 {
    if n == 0 {
        x
    } else {
        x.rotate_left(n)
    }
}

/// FF 布尔函数
#[inline(always)]
pub(crate) fn ff(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (x & z) | (y & z)
    }
}

/// GG 布尔函数
#[inline(always)]
pub(crate) fn gg(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (!x & z)
    }
}

/// P0 置换
#[inline(always)]
pub(crate) const fn p0(x: u32) -> u32 {
    x ^ rotl32(x, 9) ^ rotl32(x, 17)
}

/// P1 置换
#[inline(always)]
pub(crate) const fn p1(x: u32) -> u32 {
    x ^ rotl32(x, 15) ^ rotl32(x, 23)
}

// ────────────────────── 压缩函数 ──────────────────────

/// 对单个 512 位（64 字节）消息块执行 CF 压缩
pub(crate) fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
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
pub(crate) fn pad(tail: &[u8], total_len: u64) -> [[u8; 64]; 2] {
    let mut blocks = [[0u8; 64]; 2];

    // 复制尾部数据
    let tail_len = tail.len();
    blocks[0][..tail_len].copy_from_slice(&tail[..tail_len]);
    // 追加 0x80（1 bit）
    blocks[0][tail_len] = 0x80;

    // 64 位大端长度（bit 数）。超出 SM3 可编码长度时显式失败，禁止 release wrap。
    let bit_len = total_len
        .checked_mul(8)
        .expect("SM3 message length exceeds 2^64-1 bits");
    let len_bytes = bit_len.to_be_bytes();

    if tail_len < 56 {
        // 单块足够
        blocks[0][56..(8 + 56)].copy_from_slice(&len_bytes);
        // 第二块清零（不会被使用）
    } else {
        // 需要两块：第二块末尾放长度
        blocks[1][56..(8 + 56)].copy_from_slice(&len_bytes);
    }

    blocks
}
