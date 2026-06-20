/// 256-bit 瀹氶暱鏃犵鍙锋暣鏁?鈥?绾?Rust 瀹炵幇
///
/// 鐢ㄤ簬 SM2/SM9 鐨勬き鍦嗘洸绾胯繍绠椼€佹湁闄愬煙杩愮畻銆?/// 鍐呴儴鐢?[u64; 4] 琛ㄧず锛堝皬绔簭锛屼綆浣嶅湪鍓嶏級銆?///
/// 绠楁硶鏉ユ簮锛氭爣鍑嗗ぇ鏁拌繍绠楋紝鏃犱笓鍒╅殰纰?
use std::fmt;

/// 256-bit 鏃犵鍙锋暣鏁帮紙灏忕搴忥細words[0] 鏄渶浣庝綅锛?#[derive(Clone, Copy, PartialEq, Eq)]
pub struct U256 {
    pub words: [u64; 4],
}

impl fmt::Debug for U256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "U256({})", self.to_hex())
    }
}

impl U256 {
    pub const ZERO: Self = Self { words: [0; 4] };
    pub const ONE: Self = Self { words: [1, 0, 0, 0] };

    /// 浠?4 涓?u64 鏋勯€狅紙灏忕搴忥級
    pub const fn new(a: u64, b: u64, c: u64, d: u64) -> Self {
        Self { words: [a, b, c, d] }
    }

    /// 浠庡瓧鑺傚垏鐗囨瀯閫狅紙澶х搴忥紝鐢ㄤ簬鍥藉瘑鏍囧噯鍙傛暟锛?    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        assert!(bytes.len() <= 32, "U256: input too long");
        let mut padded = [0u8; 32];
        padded[32 - bytes.len()..].copy_from_slice(bytes);
        Self {
            words: [
                u64::from_be_bytes([padded[24], padded[25], padded[26], padded[27],
                                    padded[28], padded[29], padded[30], padded[31]]),
                u64::from_be_bytes([padded[16], padded[17], padded[18], padded[19],
                                    padded[20], padded[21], padded[22], padded[23]]),
                u64::from_be_bytes([padded[8], padded[9], padded[10], padded[11],
                                    padded[12], padded[13], padded[14], padded[15]]),
                u64::from_be_bytes([padded[0], padded[1], padded[2], padded[3],
                                    padded[4], padded[5], padded[6], padded[7]]),
            ],
        }
    }

    /// 杞负 32 瀛楄妭澶х搴?    pub fn to_bytes_be(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let be = self.words[3 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&be);
        }
        out
    }

    /// 杞负鍗佸叚杩涘埗瀛楃涓?    pub fn to_hex(&self) -> String {
        let bytes = self.to_bytes_be();
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    /// 浠?8 脳 u32 灏忕搴忓垏鐗囨瀯閫狅紙GPU shader 鍏煎鏍煎紡锛?    pub fn from_u32_slice(input: &[u32]) -> Self {
        assert!(input.len() >= 8, "U256::from_u32_slice: need at least 8 u32");
        Self {
            words: [
                (input[1] as u64) << 32 | (input[0] as u64),
                (input[3] as u64) << 32 | (input[2] as u64),
                (input[5] as u64) << 32 | (input[4] as u64),
                (input[7] as u64) << 32 | (input[6] as u64),
            ],
        }
    }

    /// 杞负 8 脳 u32 灏忕搴忥紙GPU shader 鍏煎鏍煎紡锛?    pub fn to_u32_slice(&self, output: &mut [u32]) {
        assert!(output.len() >= 8, "U256::to_u32_slice: need at least 8 u32");
        for i in 0..4 {
            output[i * 2] = self.words[i] as u32;
            output[i * 2 + 1] = (self.words[i] >> 32) as u32;
        }
    }

    /// 鏄惁涓洪浂
    pub fn is_zero(&self) -> bool {
        self.words == [0; 4]
    }

    /// 鏈€楂樹綅鏄惁涓?1锛堢敤浜庡垽鏂鍋讹紝鍗虫渶浣庢湁鏁堜綅锛?    pub fn is_odd(&self) -> bool {
        self.words[0] & 1 == 1
    }

    /// 妯?2 鍔犳硶锛堝嵆寮傛垨锛?    pub fn xor(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] ^ other.words[0],
                self.words[1] ^ other.words[1],
                self.words[2] ^ other.words[2],
                self.words[3] ^ other.words[3],
            ],
        }
    }

    /// 涓庤繍绠?    pub fn and(&self, other: &Self) -> Self {
        Self {
            words: [
                self.words[0] & other.words[0],
                self.words[1] & other.words[1],
                self.words[2] & other.words[2],
                self.words[3] & other.words[3],
            ],
        }
    }

    /// 32-bit 寰幆宸︾Щ锛堢敤浜?SM3锛?    pub fn rotl32(x: u32, n: u32) -> u32 {
        x.rotate_left(n)
    }

    /// 妯?2^256 鍔犳硶
    pub fn add_mod256(&self, other: &Self) -> Self {
        let mut carry = 0u64;
        let mut result = [0u64; 4];
        for i in 0..4 {
            let sum = self.words[i] as u128 + other.words[i] as u128 + carry as u128;
            result[i] = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 妯?2^256 鍑忔硶
    pub fn sub_mod256(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 4];
        for i in 0..4 {
            let a = self.words[i] as u128;
            let b = other.words[i] as u128 + borrow as u128;
            if a >= b {
                result[i] = (a - b) as u64;
                borrow = 0;
            } else {
                result[i] = ((a + (1u128 << 64)) - b) as u64;
                borrow = 1;
            }
        }
        Self { words: result }
    }

    /// 姣旇緝锛歴elf < other
    pub fn lt(&self, other: &Self) -> bool {
        for i in (0..4).rev() {
            if self.words[i] < other.words[i] { return true; }
            if self.words[i] > other.words[i] { return false; }
        }
        false
    }

    /// 姣旇緝锛歴elf <= other
    pub fn le(&self, other: &Self) -> bool {
        !other.lt(self)
    }

    /// 妯?p 鍔犳硶锛?self + other) mod p
    pub fn add_mod(&self, other: &Self, p: &Self) -> Self {
        let sum = self.add_mod256(other);
        // 濡傛灉婧㈠嚭锛堝嵆 sum < self锛夛紝鎴栬€?sum >= p锛屽垯鍑?p
        if sum.lt(self) || !sum.lt(p) {
            sum.sub_mod256(p)
        } else {
            sum
        }
    }

    /// 妯?p 鍑忔硶锛?self - other) mod p
    pub fn sub_mod(&self, other: &Self, p: &Self) -> Self {
        if !self.lt(other) {
            self.sub_mod256(other)
        } else {
            // self < other锛屽厛鍔?p 鍐嶅噺
            p.sub_mod256(other).add_mod256(self)
        }
    }

    /// 妯?p 涔樻硶锛?self * other) mod p
    pub fn mul_mod(&self, other: &Self, p: &Self) -> Self {
        // 512-bit 涔樻硶锛岀劧鍚庢ā绾︾畝
        let product = self.mul_wide(other);
        product.mod_reduce(p)
    }

    /// 256x256 鈫?512-bit 涔樻硶
    pub fn mul_wide(&self, other: &Self) -> U512 {
        let mut result = [0u64; 8];
        for i in 0..4 {
            let mut carry: u128 = 0;
            for j in 0..4 {
                let prod = (self.words[i] as u128) * (other.words[j] as u128)
                    + (result[i + j] as u128) + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 4] = carry as u64;
        }
        U512 { words: result }
    }

    /// 妯?p 骞虫柟锛?self^2) mod p
    pub fn sqr_mod(&self, p: &Self) -> Self {
        self.mul_mod(self, p)
    }

    /// 妯?p 姹傞€嗭細self^(-1) mod p锛堣垂椹皬瀹氱悊锛歛^(p-2) mod p锛?    pub fn inv_mod(&self, p: &Self) -> Self {
        self.pow_mod(&p.sub_mod256(&U256::new(2, 0, 0, 0)), p)
    }

    /// 妯?p 骞傝繍绠楋細self^exp mod p锛堜簩杩涘埗骞虫柟-涔樻硶锛?    pub fn pow_mod(&self, exp: &U256, p: &Self) -> Self {
        let mut result = U256::ONE;
        let mut base = *self;
        for i in 0..256 {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            if (exp.words[word_idx] >> bit_idx) & 1 == 1 {
                result = result.mul_mod(&base, p);
            }
            base = base.sqr_mod(p);
        }
        result
    }

    /// 鍙崇Щ 1 浣?    pub fn shr1(&self) -> Self {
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

/// 512-bit 瀹氶暱鏃犵鍙锋暣鏁?鈥?绾?Rust 瀹炵幇
///
/// 鐢ㄤ簬 256脳256 涔樻硶鐨勪腑闂寸粨鏋溿€佸ぇ鏁伴櫎娉曠瓑銆?/// 鍐呴儴鐢?[u64; 8] 琛ㄧず锛堝皬绔簭锛屼綆浣嶅湪鍓嶏級銆?#[derive(Clone, Copy, PartialEq, Eq)]
pub struct U512 {
    pub words: [u64; 8],
}

impl fmt::Debug for U512 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = self.to_bytes_be();
        let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
        write!(f, "U512({})", hex)
    }
}

impl U512 {
    /// 鍏ㄩ浂
    pub const ZERO: Self = Self { words: [0; 8] };
    /// 1
    pub const ONE: Self = Self { words: [1, 0, 0, 0, 0, 0, 0, 0] };

    /// 浠庝袱涓?U256 鎷兼帴鏋勯€狅細hi 鏄珮 256 浣嶏紝lo 鏄綆 256 浣?    pub fn from_u256(hi: U256, lo: U256) -> Self {
        Self {
            words: [
                lo.words[0], lo.words[1], lo.words[2], lo.words[3],
                hi.words[0], hi.words[1], hi.words[2], hi.words[3],
            ],
        }
    }

    /// 鏄惁涓洪浂
    pub fn is_zero(&self) -> bool {
        self.words == [0; 8]
    }

    /// 512 浣嶅姞娉曪紙mod 2^512锛?    pub fn add(&self, other: &Self) -> Self {
        let mut carry = 0u64;
        let mut result = [0u64; 8];
        for i in 0..8 {
            let sum = self.words[i] as u128 + other.words[i] as u128 + carry as u128;
            result[i] = sum as u64;
            carry = (sum >> 64) as u64;
        }
        Self { words: result }
    }

    /// 512 浣嶅噺娉曪紙mod 2^512锛屽亣璁?self >= other锛?    pub fn sub(&self, other: &Self) -> Self {
        let mut borrow = 0u64;
        let mut result = [0u64; 8];
        for i in 0..8 {
            let a = self.words[i] as u128;
            let b = other.words[i] as u128 + borrow as u128;
            if a >= b {
                result[i] = (a - b) as u64;
                borrow = 0;
            } else {
                result[i] = ((a + (1u128 << 64)) - b) as u64;
                borrow = 1;
            }
        }
        Self { words: result }
    }

    /// 512/256 闄ゆ硶锛氳繑鍥?(鍟? 浣欐暟)
    /// 鍟嗗彲鑳借秴杩?U256 鑼冨洿锛屾墍浠ョ敤 U512 琛ㄧず
    pub fn div_rem(&self, divisor: &U256) -> (U512, U256) {
        // Knuth Algorithm D (schoolbook long division)
        // 灏?512-bit 琚櫎鏁板拰 256-bit 闄ゆ暟閮借涓?u32 鏁扮粍渚夸簬瀹炵幇
        // 浣嗘垜浠洿鎺ュ湪 u64 涓婃搷浣滀互鎻愰珮鏁堢巼

        let mut remainder = [0u64; 8];
        remainder.copy_from_slice(&self.words);
        let mut quotient = [0u64; 8];

        // 浠庢渶楂樹綅寮€濮嬮€愪綅鍑?        for _i in (0..256u32).rev() {
            // 宸︾Щ quotient 1 浣?            let _carry_q = (quotient[7] >> 63) as u64;
            for j in (1..8).rev() {
                quotient[j] = (quotient[j] << 1) | (quotient[j - 1] >> 63);
            }
            quotient[0] = quotient[0] << 1;

            // 宸︾Щ remainder 1 浣?            let carry_r = (remainder[7] >> 63) as u64;
            for j in (1..8).rev() {
                remainder[j] = (remainder[j] << 1) | (remainder[j - 1] >> 63);
            }
            remainder[0] = remainder[0] << 1;

            // 灏嗗師鏈€楂樹綅鏀惧叆 remainder[0] 鐨勬渶浣庝綅
            // 杩欓噷鐢?carry_r 鏀惧叆
            if carry_r != 0 {
                remainder[0] |= 1;
            }

            // 灏濊瘯鍑忓幓闄ゆ暟锛?56-bit锛屾斁鍦ㄤ綆 4 涓?word锛?            // remainder 鏄惁 >= divisor锛?            let ge = {
                let mut is_ge = true;
                for j in (4..8).rev() {
                    if remainder[j] > 0 {
                        break;
                    }
                }
                // 瀹為檯姣旇緝 remainder[0..4] vs divisor.words[0..4]
                // 鍏堢湅 remainder[4..8] 鏄惁鍏ㄩ浂
                let mut high_zero = true;
                for j in 4..8 {
                    if remainder[j] != 0 {
                        high_zero = false;
                        break;
                    }
                }
                if !high_zero {
                    is_ge = true;
                } else {
                    for j in (0..4).rev() {
                        if remainder[j] > divisor.words[j] { break; }
                        if remainder[j] < divisor.words[j] { is_ge = false; break; }
                    }
                }
                is_ge
            };

            if ge {
                // remainder -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let a = remainder[j] as u128;
                    let b = divisor.words[j] as u128 + borrow as u128;
                    if a >= b {
                        remainder[j] = (a - b) as u64;
                        borrow = 0;
                    } else {
                        remainder[j] = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 浼犳挱 borrow 鍒伴珮 4 涓?word
                for j in 4..8 {
                    if borrow == 0 { break; }
                    if remainder[j] >= borrow {
                        remainder[j] -= borrow;
                        borrow = 0;
                    } else {
                        remainder[j] = remainder[j].wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        (Self { words: quotient }, U256::new(remainder[0], remainder[1], remainder[2], remainder[3]))
    }

    /// 浠庡ぇ绔簭瀛楄妭鍒囩墖鏋勯€?    pub fn from_bytes_be(bytes: &[u8]) -> Self {
        assert!(bytes.len() <= 64, "U512: input too long");
        let mut padded = [0u8; 64];
        padded[64 - bytes.len()..].copy_from_slice(bytes);
        Self {
            words: [
                u64::from_be_bytes(padded[56..64].try_into().unwrap()),
                u64::from_be_bytes(padded[48..56].try_into().unwrap()),
                u64::from_be_bytes(padded[40..48].try_into().unwrap()),
                u64::from_be_bytes(padded[32..40].try_into().unwrap()),
                u64::from_be_bytes(padded[24..32].try_into().unwrap()),
                u64::from_be_bytes(padded[16..24].try_into().unwrap()),
                u64::from_be_bytes(padded[8..16].try_into().unwrap()),
                u64::from_be_bytes(padded[0..8].try_into().unwrap()),
            ],
        }
    }

    /// 杞负 64 瀛楄妭澶х搴?    pub fn to_bytes_be(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for i in 0..8 {
            let be = self.words[7 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&be);
        }
        out
    }

    /// 鑾峰彇绗?i 浣嶏紙bit 0 = 鏈€浣庝綅锛?    pub fn bit(&self, i: u32) -> bool {
        if i >= 512 { return false; }
        let word_idx = (i / 64) as usize;
        let bit_idx = i % 64;
        (self.words[word_idx] >> bit_idx) & 1 == 1
    }

    /// 鏈夋晥浣嶆暟锛堟渶楂?1-bit 鐨勪綅缃?+ 1锛?    pub fn bit_len(&self) -> u32 {
        for i in (0..8).rev() {
            if self.words[i] != 0 {
                return (i as u32) * 64 + (64 - self.words[i].leading_zeros());
            }
        }
        0
    }

    /// 512x512 鈫?1024-bit 涔樻硶锛岃繑鍥?(楂樹綅 U512, 浣庝綅 U512)
    pub fn mul_wide(&self, other: &Self) -> (U512, U512) {
        let mut result = [0u64; 16];
        for i in 0..8 {
            let mut carry: u128 = 0;
            for j in 0..8 {
                let prod = (self.words[i] as u128) * (other.words[j] as u128)
                    + (result[i + j] as u128) + carry;
                result[i + j] = prod as u64;
                carry = prod >> 64;
            }
            result[i + 8] = carry as u64;
        }
        let lo = U512 { words: [result[0], result[1], result[2], result[3], result[4], result[5], result[6], result[7]] };
        let hi = U512 { words: [result[8], result[9], result[10], result[11], result[12], result[13], result[14], result[15]] };
        (hi, lo)
    }

    /// 姣旇緝 self 鍜?other锛氳繑鍥?Ordering
    pub fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        for i in (0..8).rev() {
            if self.words[i] > other.words[i] { return std::cmp::Ordering::Greater; }
            if self.words[i] < other.words[i] { return std::cmp::Ordering::Less; }
        }
        std::cmp::Ordering::Equal
    }

    /// 1024/256 闄ゆ硶锛?024 浣嶈闄ゆ暟 (hi, lo) 闄や互 256 浣?divisor
    /// 杩斿洖 (鍟嗙殑浣?512 浣? 鍟嗙殑楂?512 浣? 浣欐暟)
    /// 鍟嗘渶澶?768 浣?    pub fn div_rem_1024(hi: &U512, lo: &U512, divisor: &U256) -> (U512, U256) {
        // 灏?1024-bit 琚櫎鏁拌〃绀轰负 [u64; 16]
        let mut dividend = [0u64; 16];
        dividend[0..8].copy_from_slice(&lo.words);
        dividend[8..16].copy_from_slice(&hi.words);

        let mut quotient = [0u64; 16];

        // 浠庢渶楂樹綅寮€濮嬮€愪綅鍑?        for _i in (0..768u32).rev() {
            // 宸︾Щ quotient 1 浣?            for j in (1..16).rev() {
                quotient[j] = (quotient[j] << 1) | (quotient[j - 1] >> 63);
            }
            quotient[0] = quotient[0] << 1;

            // 宸︾Щ dividend 1 浣?            let _top_bit = (dividend[15] >> 63) as u64;
            for j in (1..16).rev() {
                dividend[j] = (dividend[j] << 1) | (dividend[j - 1] >> 63);
            }
            dividend[0] = dividend[0] << 1;
            // top_bit 宸蹭涪澶?(鍟?< p^3 鎵€浠?top_bit 搴旇鎬绘槸 0)

            // 妫€鏌?dividend >= divisor
            let can_sub = {
                // 鍏堟鏌ラ珮浣?[4..16] 鏄惁鍏ㄩ浂
                let mut high_all_zero = true;
                for j in 4..16 {
                    if dividend[j] != 0 {
                        high_all_zero = false;
                        break;
                    }
                }
                if !high_all_zero {
                    true
                } else {
                    // 姣旇緝浣?4 涓?word 鍜?divisor
                    let mut ge = true;
                    for j in (0..4).rev() {
                        if dividend[j] > divisor.words[j] { break; }
                        if dividend[j] < divisor.words[j] { ge = false; break; }
                    }
                    ge
                }
            };

            if can_sub {
                // dividend -= divisor
                let mut borrow = 0u64;
                for j in 0..4 {
                    let a = dividend[j] as u128;
                    let b = divisor.words[j] as u128 + borrow as u128;
                    if a >= b {
                        dividend[j] = (a - b) as u64;
                        borrow = 0;
                    } else {
                        dividend[j] = ((a + (1u128 << 64)) - b) as u64;
                        borrow = 1;
                    }
                }
                // 浼犳挱 borrow
                for j in 4..16 {
                    if borrow == 0 { break; }
                    if dividend[j] >= borrow {
                        dividend[j] -= borrow;
                        borrow = 0;
                    } else {
                        dividend[j] = dividend[j].wrapping_sub(borrow);
                        borrow = 1;
                    }
                }
                quotient[0] |= 1;
            }
        }

        let q_lo = U512 { words: [quotient[0], quotient[1], quotient[2], quotient[3], quotient[4], quotient[5], quotient[6], quotient[7]] };
        let rem = U256::new(dividend[0], dividend[1], dividend[2], dividend[3]);
        (q_lo, rem)
    }

    /// 妯＄害绠€锛氫娇鐢ㄩ€愬瓧鍑忔硶瀹炵幇 512-bit mod 256-bit
    pub fn mod_reduce(&self, p: &U256) -> U256 {
        // 灏?U512 鐪嬩綔 512-bit 琚櫎鏁帮紝p 鏄?256-bit 闄ゆ暟
        // 浣跨敤閫愪綅鍑忔硶锛坰choolbook long division锛?        let mut r = [0u64; 8];
        r.copy_from_slice(&self.words);

        // 浠庢渶楂樹綅寮€濮嬶紝閫愪綅灏濊瘯鍑?p<<i
        for i in (0..256u32).rev() {
            // 璁＄畻 p << i
            let shift_words = (i / 64) as usize;
            let shift_bits = i % 64;

            // 鏋勯€?p << i
            let mut shifted = [0u64; 8];
            if shift_words < 8 {
                for j in (0..4).rev() {
                    let dest = j + shift_words;
                    if dest < 8 {
                        if shift_bits == 0 {
                            shifted[dest] = p.words[j];
                        } else {
                            shifted[dest] = p.words[j] << shift_bits;
                            if dest + 1 < 8 {
                                shifted[dest + 1] |= p.words[j] >> (64 - shift_bits);
                            }
                        }
                    }
                }
            }

            // 濡傛灉 r >= shifted锛屽垯 r -= shifted
            if cmp_u512(&r, &shifted) >= 0 {
                sub_u512(&mut r, &shifted);
            }
        }

        U256::new(r[0], r[1], r[2], r[3])
    }
}

/// 姣旇緝涓や釜 U512锛氳繑鍥?1 (a > b), 0 (a == b), -1 (a < b)
fn cmp_u512(a: &[u64; 8], b: &[u64; 8]) -> i32 {
    for i in (0..8).rev() {
        if a[i] > b[i] { return 1; }
        if a[i] < b[i] { return -1; }
    }
    0
}

/// U512 鍑忔硶锛歛 -= b锛堝亣璁?a >= b锛?fn sub_u512(a: &mut [u64; 8], b: &[u64; 8]) {
    let mut borrow = 0u64;
    for i in 0..8 {
        let (diff1, b1) = a[i].overflowing_sub(b[i]);
        let (diff2, b2) = diff1.overflowing_sub(borrow);
        a[i] = diff2;
        borrow = (b1 as u64) + (b2 as u64);
    }
}

#[cfg(test)]
#[path = "big_int_tests.rs"]
mod big_int_tests;
