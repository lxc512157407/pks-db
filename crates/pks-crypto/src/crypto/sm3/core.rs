//! SM3 核心算法：常量、工具函数、压缩函数、消息填充
//!
//! SM3 密码杂凑算法 — GB/T 32905-2016
//! 256 位输出，与 SHA-256 同族但常数、布尔函数、置换函数不同。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
#![allow(clippy::expect_used)]
// ────────────────────── 常量 ──────────────────────

/// 初始向量 IV
pub(crate) const IV: [u32; 8] = [
    0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d, 0xb0fb0e4e,
];

// ────────────────────── 工具函数 ──────────────────────
// 注：T_j 常量已合并到 optimization::ROTATED_T_J（编译期预计算 rotl(T_j, j%32)），
// FF/GG 布尔函数已内联到 compress 的 sm3_round! 宏中（无分支，铁律 22 去重）。

/// 循环左移
#[inline(always)]
pub(crate) const fn rotl32(x: u32, n: u32) -> u32 {
    if n == 0 { x } else { x.rotate_left(n) }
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

// ────────────────────── 消息扩展 ──────────────────────

/// 从 64 字节消息块计算消息扩展字 W[0..68]。
///
/// 递推关系（GB/T 32905-2016 §5.3.2）：
///   W[j] = P1(W[j-16] ⊕ W[j-9] ⊕ (W[j-3] ≪ 15)) ⊕ (W[j-13] ≪ 7) ⊕ W[j-6]
///
/// 注意：只计算 W[68]，不再预计算 W'[64]。
/// W'[j] = W[j] ⊕ W[j+4] 在压缩循环内即时计算（HI-SM3 合并思路，
/// 省去 256 字节栈空间，降低缓存压力）。
#[inline(always)]
fn expand_message(block: &[u8; 64]) -> [u32; 68] {
    let mut w = [0u32; 68];
    // W0..W15：大端字节序解包
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    // W16..W67：递推扩展
    for j in 16..68 {
        w[j] = p1(w[j - 16] ^ w[j - 9] ^ rotl32(w[j - 3], 15)) ^ rotl32(w[j - 13], 7) ^ w[j - 6];
    }
    w
}

// ────────────────────── 压缩函数 ──────────────────────

/// SM3 压缩函数单轮迭代宏。
///
/// 用宏而非函数，避免 8 个可变状态的引用传递开销；同时消除前 16 轮
/// 与后 48 轮之间的代码重复（铁律 22：>3 处相似代码必须提取）。
///
/// 参数：
/// - `$ff` / `$gg`：本轮的 FF/GG 布尔函数表达式（在赋值 d=c 等之前求值）
/// - W'[j] 即时算：`w[j] ^ w[j+4]`
macro_rules! sm3_round {
    ($a:ident,$b:ident,$c:ident,$d:ident,$e:ident,$f:ident,$g:ident,$h:ident,$j:expr,$ff:expr,$gg:expr,$w:expr) => {
        let a12 = rotl32($a, 12);
        // ROTATED_T_J[j] 已编译期预计算 rotl(T_j, j%32)，省一次运行时旋转
        let ss1 = rotl32(
            a12.wrapping_add($e)
                .wrapping_add(crate::crypto::sm3::optimization::ROTATED_T_J[$j]),
            7,
        );
        let ss2 = ss1 ^ a12;
        let tt1 = $ff
            .wrapping_add($d)
            .wrapping_add(ss2)
            .wrapping_add($w[$j] ^ $w[$j + 4]);
        let tt2 = $gg
            .wrapping_add($h)
            .wrapping_add(ss1)
            .wrapping_add($w[$j]);
        $d = $c;
        $c = rotl32($b, 9);
        $b = $a;
        $a = tt1;
        $h = $g;
        $g = rotl32($f, 19);
        $f = $e;
        $e = p0(tt2);
    };
}

/// 对单个 512 位（64 字节）消息块执行 CF 压缩。
///
/// 优化（Plan 21 R9 + HI-SM3 §3.3 启发）：
/// 1. `ROTATED_T_J` 查表替代每轮 `rotl(t_j, j%32)`
/// 2. 拆分前 16 轮 / 后 48 轮，消除 FF/GG 条件分支
/// 3. 即时算 `W'[j] = W[j] ⊕ W[j+4]`，省去 W'[64] 预计算
pub(crate) fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let w = expand_message(block);
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    // 前 16 轮：FF = X⊕Y⊕Z，GG = X⊕Y⊕Z（无分支）
    for j in 0..16 {
        sm3_round!(a, b, c, d, e, f, g, h, j, a ^ b ^ c, e ^ f ^ g, w);
    }

    // 后 48 轮：FF = Maj(X,Y,Z)，GG = (X∧Y)∨(¬X∧Z)（无分支）
    for j in 16..64 {
        sm3_round!(
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            h,
            j,
            (a & b) | (a & c) | (b & c),
            (e & f) | (!e & g),
            w
        );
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
///
/// # Panics
///
/// 消息长度超过 2^64-1 位时触发（实际不可能）。
#[allow(clippy::expect_used)] // 实际消息不会超 2^64-1 位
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
