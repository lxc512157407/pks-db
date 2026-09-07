//! 256-bit 定长无符号整数 — 纯 Rust 实现
//!
//! 用于 SM2/SM9 的椭圆曲线运算、有限域运算。
//! 内部用 [u64; 4] 表示（小端序，低位在前）。
//!
//! 算法来源：标准大数运算，无专利障碍
//!
//! 实现成熟度: [Full]

use std::fmt;

use zeroize::Zeroize;

/// 256-bit 无符号整数（小端序：words[0] 是最低位）
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct U256 {
    pub words: [u64; 4],
}

impl fmt::Debug for U256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "U256({})", self.to_hex())
    }
}

/// S2.15: 为 U256 实现安全清零，用于国密私钥/主密钥离开作用域时擦除内存。
impl Zeroize for U256 {
    fn zeroize(&mut self) {
        // 使用 volatile write 逐字清零，防止编译器优化
        for word in self.words.iter_mut() {
            // safety: word 指向自身 words 数组的合法元素
            unsafe {
                std::ptr::write_volatile(word, 0u64);
            }
        }
        // 编译器屏障，确保清零不被重排到 Drop 之后
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl U256 {
    pub const ZERO: Self = Self { words: [0; 4] };
    pub const ONE: Self = Self {
        words: [1, 0, 0, 0],
    };

    /// 从 4 个 u64 构造（小端序）
    pub const fn new(a: u64, b: u64, c: u64, d: u64) -> Self {
        Self {
            words: [a, b, c, d],
        }
    }

    /// 是否为零
    pub fn is_zero(&self) -> bool {
        self.words == [0; 4]
    }

    /// 最高位是否为 1（用于判断奇偶，即最低有效位）
    pub fn is_odd(&self) -> bool {
        self.words[0] & 1 == 1
    }

    /// 模 2 加法（即异或）
    pub fn xor(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] ^ other.words[0],
                self.words[1] ^ other.words[1],
                self.words[2] ^ other.words[2],
                self.words[3] ^ other.words[3],
            ],
        }
    }

    /// 与运算
    pub fn and(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] & other.words[0],
                self.words[1] & other.words[1],
                self.words[2] & other.words[2],
                self.words[3] & other.words[3],
            ],
        }
    }

    /// 32-bit 循环左移（用于 SM3）
    pub fn rotl32(x: u32, n: u32) -> u32 {
        x.rotate_left(n)
    }

    /// 模 2^256 加法
    pub fn add_mod256(&self, other: &Self) -> Self {
        let mut carry = 0u64;
        let mut result = [0u64; 4];
        for ((r, &a), &b) in result.iter_mut().zip(&self.words).zip(&other.words) {
            let sum = a as u128 + b as u128 + carry as u128;
            *r = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 模 2^256 减法
    pub fn sub_mod256(&self, other: &Self) -> Self {
        let (result, _) = Self::sub_words(&self.words, &other.words);
        Self { words: result }
    }

    /// 固定路径 256-bit 减法，返回 (a-b mod 2^256, borrow)。
    ///
    /// 用 `overflowing_sub` 的 carry flag 表示借位，避免基于私有中间值分支。
    pub(crate) fn sub_words(a: &[u64; 4], b: &[u64; 4]) -> ([u64; 4], u64) {
        let mut borrow = 0u64;
        let mut result = [0u64; 4];
        // 迭代器 zip 三方遍历，消除变量索引（长度恒等 4）
        for ((r, &a), &b) in result.iter_mut().zip(a).zip(b) {
            let (diff1, b1) = a.overflowing_sub(b);
            let (diff2, b2) = diff1.overflowing_sub(borrow);
            *r = diff2;
            borrow = (b1 as u64) | (b2 as u64);
        }
        (result, borrow)
    }

    /// 固定路径条件选择：mask=全 1 选 a，mask=0 选 b。
    pub(crate) fn select_words(a: &[u64; 4], b: &[u64; 4], mask: u64) -> [u64; 4] {
        [
            (a[0] & mask) | (b[0] & !mask),
            (a[1] & mask) | (b[1] & !mask),
            (a[2] & mask) | (b[2] & !mask),
            (a[3] & mask) | (b[3] & !mask),
        ]
    }

    /// 比较：self < other
    pub fn lt(&self, other: &Self) -> bool {
        // CRYPTO-005 修复：常量时间。self < other ⟺ (self - other) 在 256-bit 下借位。
        // sub_words 遍历全部 4 word 无 short-circuit，不泄漏首个差异 word 位置（原实现按 word 早退）。
        // 用于 nonce k / 私钥 d / 主密钥 ks 的范围检查（< n）。
        let (_, borrow) = Self::sub_words(&self.words, &other.words);
        borrow != 0
    }

    /// 比较：self <= other
    pub fn le(&self, other: &Self) -> bool {
        !other.lt(self)
    }

    /// 模 p 加法：(self + other) mod p
    pub fn add_mod(&self, other: &Self, p: &Self) -> Self {
        let mut carry = 0u64;
        let mut sum_words = [0u64; 4];
        // 迭代器 zip 三方遍历，消除变量索引（长度恒等 4）
        for (out, (&a, &b)) in sum_words
            .iter_mut()
            .zip(self.words.iter().zip(&other.words))
        {
            let sum = a as u128 + b as u128 + carry as u128;
            *out = sum as u64;
            carry = (sum >> 64) as u64;
        }

        // 无条件计算 sum - p；若没有借位或原加法有进位，则选择 reduced。
        let (reduced, borrow) = Self::sub_words(&sum_words, &p.words);
        let reduce = carry | (1 ^ borrow);
        let mask = 0u64.wrapping_sub(reduce);
        Self {
            words: Self::select_words(&reduced, &sum_words, mask),
        }
    }

    /// 模 p 减法：(self - other) mod p
    pub fn sub_mod(&self, other: &Self, p: &Self) -> Self {
        let (diff, borrow) = Self::sub_words(&self.words, &other.words);

        // 若 self < other，则 diff 是 2^256 下的借位结果，需要加回 p。
        // 两条路径都计算，再按 borrow mask 选择，避免私有值分支。
        let mut carry = 0u64;
        let mut wrapped = [0u64; 4];
        // 迭代器 zip 三方遍历，消除变量索引（长度恒等 4）
        for (out, (&d, &p)) in wrapped.iter_mut().zip(diff.iter().zip(&p.words)) {
            let sum = d as u128 + p as u128 + carry as u128;
            *out = sum as u64;
            carry = (sum >> 64) as u64;
        }

        let mask = 0u64.wrapping_sub(borrow);
        Self {
            words: Self::select_words(&wrapped, &diff, mask),
        }
    }

    /// 模 p 乘法：(self * other) mod p
    pub fn mul_mod(&self, other: &Self, p: &Self) -> Self {
        // 512-bit 乘法，然后模约简
        let product = self.mul_wide(other);
        product.mod_reduce(p)
    }

    /// 256x256 → 512-bit 乘法
    pub fn mul_wide(&self, other: &Self) -> super::U512 {
        let mut result = [0u64; 8];
        // i/j ∈ 0..4 且 result 长 8，i+j ≤ 6、i+4 ≤ 7 恒在界内；
        // 用 get/get_mut 显式消除裸索引
        for i in 0..4 {
            let mut carry: u128 = 0;
            let a = self.words.get(i).copied().unwrap_or(0);
            for j in 0..4 {
                let b = other.words.get(j).copied().unwrap_or(0);
                let acc = result.get(i + j).copied().unwrap_or(0);
                let prod = (a as u128) * (b as u128) + (acc as u128) + carry;
                if let Some(slot) = result.get_mut(i + j) {
                    *slot = prod as u64;
                }
                carry = prod >> 64;
            }
            if let Some(slot) = result.get_mut(i + 4) {
                *slot = carry as u64;
            }
        }
        super::U512 { words: result }
    }

    /// 256-bit 平方 → 512-bit。
    ///
    /// **决策**（2026-06-28，plan21 §6½ asm 层诊断后）：直接复用 mul_wide。
    ///
    /// 历史背景：曾尝试专用 sqr 公式（利用 a[i]*a[j] = a[j]*a[i] 对称性，10 次
    /// 乘法 vs mul_wide 的 16 次）。但实测发现：
    /// - 专用 sqr 版用 [u128; 8] 累加器（8 个独立 u128），编译器无法生成
    ///   mul+adcx+adox 序列，实测 12ns。
    /// - mul_wide 用行优先 + 单 carry chain，编译器优化为 5ns。
    /// - 专用 sqr 反而比 mul_wide 慢 2.4x！多次尝试手写 carry chain 均引入正确性 bug。
    ///
    /// 结论：放弃 sqr_wide 的算术层优化（10 vs 16 次乘法），直接复用 mul_wide。
    /// 后续若要进一步加速，需进入 asm! 层（参考 SM9 的 cios_bmi2.rs 路径）。
    pub fn sqr_wide(&self) -> super::U512 {
        self.mul_wide(self)
    }

    /// 模 p 平方：(self^2) mod p
    pub fn sqr_mod(&self, p: &Self) -> Self {
        self.mul_mod(self, p)
    }

    /// 模 p 求逆：self^(-1) mod p（费马小定理：a^(p-2) mod p）
    pub fn inv_mod(&self, p: &Self) -> Self {
        self.pow_mod(&p.sub_mod256(&U256::new(2, 0, 0, 0)), p)
    }

    /// 模 p 幂运算：self^exp mod p（右到左固定 256 轮二进制平方乘法，常量时间）
    ///
    /// 🟠-1 修复（09-crypto 审计）：原实现先从 MSB 向下扫描找到 `exp` 的最高有效位
    /// （`start_bit`），再从该位开始迭代。该扫描循环的迭代次数 = (255 - MSB 位置)，
    /// 直接泄漏指数的位长度——对 SM9/SM2 这类密钥材料（私钥标量 d、 nonce k、
    /// 主密钥 ks）构成时序侧信道。
    ///
    /// 修复方案：改为**固定 256 轮**右到左（R→L）square-and-multiply：
    ///   - 每轮无条件执行 `base = base² mod p`（square）
    ///   - 每轮无条件执行 `result · base` 计算，但用 `select_words` 常量时间选择：
    ///     exp 位 = 1 → 用乘积替换 result；exp 位 = 0 → 保持 result 不变
    ///   - 总迭代数恒为 256（不随 exp 值变化），消除了 MSB 扫描的时序差异
    ///
    /// 底层 `sqr_mod`/`mul_mod`/`add_mod`/`sub_mod` 均已常量时间（CT select，
    /// 见 CRYPTO-005/CRYPTO-008）；本修复补齐了模幂层的最后一处非常量时间分支。
    ///
    /// 安全性：抵抗时序侧信道。仍非常量时间内存访问（mul_mod 内 mul_wide 循环
    /// 固定 16 次），已足够——完整抗侧信道需 bitsliced 实现，超出本函数范畴。
    pub fn pow_mod(&self, exp: &U256, p: &Self) -> Self {
        // 固定从 1 开始，逐位处理 exp 的 256 bit（右到左：bit 0 → bit 255）。
        // 无论 exp 实际值如何，循环恒跑 256 轮——原 MSB 扫描的早退被消除。
        let mut result = U256::ONE;
        let mut base = *self;

        for i in 0..256 {
            let w = i / 64;
            let b = i % 64;
            // w ≤ 255/64 = 3 恒在 words[4] 界内；get 兜底 0 消除裸索引
            let bit = ((exp.words.get(w).copied().unwrap_or(0)) >> b) & 1;

            // 无条件计算乘积（即使 bit=0 也算，避免分支泄漏），
            // 再用 select_words 按 bit 位选择：bit=1 取 product，bit=0 保持 result。
            let product = result.mul_mod(&base, p);
            let mask = 0u64.wrapping_sub(bit); // bit=1 → 全 1，bit=0 → 全 0
            result = Self {
                words: Self::select_words(&product.words, &result.words, mask),
            };

            // 无条件平方
            base = base.sqr_mod(p);
        }
        result
    }

    /// 右移 1 位
    pub fn shr1(&self) -> Self {
        Self {
            words: [
                (self.words[0] >> 1) | (self.words[1] << 63),
                (self.words[1] >> 1) | (self.words[2] << 63),
                (self.words[2] >> 1) | (self.words[3] << 63),
                self.words[3] >> 1,
            ],
        }
    }
}
