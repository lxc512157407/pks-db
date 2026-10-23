//! BATCH-130：HyperLogLog 命令族——`PFADD` / `PFCOUNT` / `PFMERGE`。
//!
//! # 算法与编码（可核验）
//!
//! 标准 HLL（Flajolet et al. 2007；与 Redis 同构）：
//! - 哈希 = MurmurHash64A（**与 Redis HLL 同算法同种子** `0xadc83b19`，
//!   计数口径可比）；高 `p=14` 位选寄存器（16384 个），
//!   剩余 50 位取前导零数 +1 作为 ρ（上限 51）；
//! - 稠密编码 = 16384 × 6bit 寄存器（12288 字节），无稀疏编码（较 Redis 少
//!   稀疏内存优化，语义与计数误差一致；诚实登记）；
//! - 估计 = 调和平均 + 小范围线性计数修正（与 Redis `hllCount` 同式），
//!   标准误差 ≈ 0.81%。
//!
//! # 存储形态
//!
//! 值 = `[magic "HYLL"][dense 12288B]` 共 12292 字节，随普通 string 存引擎
//! （同 bitmap 的 string 视图思路；`PFCOUNT` 对不存在的 key 视为空 HLL 返回 0，
//! 对损坏/非 HLL 值回 Redis 同款 `WRONGTYPE Key is not a valid HyperLogLog string value.`）。
//! `PFCOUNT` 多 key = 寄存器逐 max 合并后估计（不落盘）；`PFMERGE` 落合并结果。
//!
//! # 能力边界
//!
//! - 不支持稀疏编码 / `PFDEBUG` / `PFSELFTEST`（Redis 内部调试面）；
//! - key 值被 `SET` 覆盖成非 HLL 字符串后再 `PFADD` 会报 WRONGTYPE（Redis 同）。

use super::*;

/// 寄存器位数（16384 个寄存器，标准误差 0.81%）。
const P: u32 = 14;
const REGISTERS: usize = 1 << P;
const DENSE_BYTES: usize = REGISTERS * 6 / 8;
const MAGIC: &[u8; 4] = b"HYLL";

/// 6bit 寄存器取值上限（ρ 最大 = 51；6bit 容量 63，留余量）。
const RHO_MAX: u8 = 51;

fn hll_blob() -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + DENSE_BYTES);
    v.extend_from_slice(MAGIC);
    v.resize(4 + DENSE_BYTES, 0);
    v
}

fn is_hll(v: &[u8]) -> bool {
    v.len() == 4 + DENSE_BYTES && &v[..4] == MAGIC
}

/// 读第 i 个 6bit 寄存器（稠密编码：i*6 位起，跨字节取）。
#[inline]
fn reg_get(buf: &[u8], i: usize) -> u8 {
    let bit = i * 6;
    let byte = bit / 8;
    let shift = bit % 8;
    // 从 16 位窗口取（末尾可能跨字节；DENSE 尾部有 0 填充余量）
    let lo = buf[byte] as u16;
    let hi = if byte + 1 < buf.len() { buf[byte + 1] as u16 } else { 0 };
    ((lo | (hi << 8)) >> shift) as u8 & 0x3f
}

/// 写第 i 个 6bit 寄存器。
#[inline]
fn reg_set(buf: &mut [u8], i: usize, val: u8) {
    let bit = i * 6;
    let byte = bit / 8;
    let shift = bit % 8;
    let cur = (buf[byte] as u16)
        | ((if byte + 1 < buf.len() { buf[byte + 1] as u16 } else { 0 }) << 8);
    let mask = !(0x3fu16 << shift);
    let next = (cur & mask) | ((val as u16 & 0x3f) << shift);
    buf[byte] = (next & 0xff) as u8;
    if byte + 1 < buf.len() {
        buf[byte + 1] = (next >> 8) as u8;
    }
}

/// MurmurHash64A（与 Redis HLL 同算法同种子 `0xadc83b19`；内联实现，
/// 零新依赖——HLL 的估计质量取决于均匀性，Murmur64A 是 Redis 的实测选择）。
fn murmur64a(data: &[u8]) -> u64 {
    const M: u64 = 0xc6a4_a793_5bd1_e995;
    const R: u32 = 47;
    let seed: u64 = 0xadc8_3b19;
    let len = data.len();
    let mut h: u64 = seed ^ (len as u64).wrapping_mul(M);
    let nblocks = len / 8;
    for i in 0..nblocks {
        let mut k = u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap());
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h ^= k;
        h = h.wrapping_mul(M);
    }
    let tail = &data[nblocks * 8..];
    for (i, &b) in tail.iter().enumerate() {
        h ^= (b as u64) << (8 * i);
    }
    if !tail.is_empty() {
        h = h.wrapping_mul(M);
    }
    h ^= h >> R;
    h = h.wrapping_mul(M);
    h ^= h >> R;
    h
}

/// 元素 → (寄存器下标, ρ)。
fn hash_element(elem: &[u8]) -> (usize, u8) {
    let h = murmur64a(elem);
    let idx = (h >> (64 - P)) as usize;
    // 剩余位：左对齐到 64 位后取前导零 +1
    let rest = h << P;
    let rho = if rest == 0 {
        // 剩余位全 0：ρ = 剩余位数 + 1（上限）
        (64 - P + 1) as u8
    } else {
        (rest.leading_zeros() + 1) as u8
    };
    (idx, rho.min(RHO_MAX))
}

/// Redis `hllCount` 同式估计：调和平均 + 线性计数小范围修正。
fn estimate(regs: &[u8]) -> u64 {
    let m = REGISTERS as f64;
    let alpha = 0.7213 / (1.0 + 1.079 / m);
    let mut sum = 0.0f64;
    let mut zeros = 0u64;
    for i in 0..REGISTERS {
        let r = reg_get(regs, i);
        if r == 0 {
            zeros += 1;
        }
        sum += 1.0 / (1u64 << r) as f64;
    }
    let raw = alpha * m * m / sum;
    // Redis 同式：E < 2.5m 且空寄存器 > 0 ⇒ 线性计数
    if raw < 2.5 * m && zeros > 0 {
        return (m * (m / zeros as f64).ln()).round() as u64;
    }
    raw.round() as u64
}

fn wrongtype() -> Reply {
    Reply::err("WRONGTYPE Key is not a valid HyperLogLog string value.")
}

/// `PFADD key [element ...]`
pub(crate) fn cmd_pfadd(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'pfadd'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut changed = false;
    let mut blob = match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(None) => hll_blob(),
        Ok(Some(v)) => {
            if !is_hll(&v) {
                return wrongtype();
            }
            v
        }
        Err(e) => return Reply::err(format!("get failed: {e:?}")),
    };
    for elem in &rest[1..] {
        let (idx, rho) = hash_element(elem);
        if reg_get(&blob[4..], idx) < rho {
            reg_set(&mut blob[4..], idx, rho);
            changed = true;
        }
    }
    if changed || rest.len() == 1 {
        if let Err(e) = h.engine.insert(h.db_ns(), &rest[0], &blob) {
            return Reply::err(format!("pfadd failed: {e:?}"));
        }
    }
    Reply::Integer(changed as i64)
}

/// `PFCOUNT key [key ...]`
pub(crate) fn cmd_pfcount(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'pfcount'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if rest.len() == 1 {
        return match h.engine.get(h.db_ns(), &rest[0]) {
            Ok(None) => Reply::Integer(0),
            Ok(Some(v)) => {
                if !is_hll(&v) {
                    return wrongtype();
                }
                Reply::Integer(estimate(&v[4..]) as i64)
            }
            Err(_) => Reply::Integer(0),
        };
    }
    // 多 key：寄存器逐 max 合并（不落盘）
    let mut merged = vec![0u8; DENSE_BYTES];
    for key in rest {
        match h.engine.get(h.db_ns(), key) {
            Ok(None) => {}
            Ok(Some(v)) => {
                if !is_hll(&v) {
                    return wrongtype();
                }
                for i in 0..REGISTERS {
                    let r = reg_get(&v[4..], i);
                    if r > reg_get(&merged, i) {
                        reg_set(&mut merged, i, r);
                    }
                }
            }
            Err(_) => {}
        }
    }
    Reply::Integer(estimate(&merged) as i64)
}

/// `PFMERGE dest [source ...]`
pub(crate) fn cmd_pfmerge(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'pfmerge'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let dest = &rest[0];
    let mut merged = vec![0u8; DENSE_BYTES];
    // dest 自身也是输入（Redis 语义：PFMERGE dest src... = dest ∪ src...）
    for key in rest {
        match h.engine.get(h.db_ns(), key) {
            Ok(None) => {}
            Ok(Some(v)) => {
                if !is_hll(&v) {
                    return wrongtype();
                }
                for i in 0..REGISTERS {
                    let r = reg_get(&v[4..], i);
                    if r > reg_get(&merged, i) {
                        reg_set(&mut merged, i, r);
                    }
                }
            }
            Err(_) => {}
        }
    }
    let mut blob = hll_blob();
    blob[4..].copy_from_slice(&merged);
    match h.engine.insert(h.db_ns(), dest, &blob) {
        Ok(_) => Reply::ok(),
        Err(e) => Reply::err(format!("pfmerge failed: {e:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_get_set_roundtrip_all_positions() {
        // 6bit 跨字节读写：抽查首/中/尾寄存器
        let mut buf = vec![0u8; DENSE_BYTES];
        for i in [0usize, 1, 2, 3, REGISTERS / 2, REGISTERS - 2, REGISTERS - 1] {
            reg_set(&mut buf, i, 0x3f);
            assert_eq!(reg_get(&buf, i), 0x3f, "reg {i}");
            reg_set(&mut buf, i, 0);
            assert_eq!(reg_get(&buf, i), 0, "reg {i}");
            reg_set(&mut buf, i, 17);
            assert_eq!(reg_get(&buf, i), 17, "reg {i}");
        }
    }

    #[test]
    fn hash_element_is_deterministic_and_bounded() {
        let (i1, r1) = hash_element(b"alice");
        let (i2, r2) = hash_element(b"alice");
        assert_eq!((i1, r1), (i2, r2));
        assert!(i1 < REGISTERS);
        assert!(r1 >= 1 && r1 <= RHO_MAX);
        // 不同元素分布到不同寄存器（弱断言，防哈希退化成常量）
        let mut seen = std::collections::HashSet::new();
        for i in 0..1000u32 {
            seen.insert(hash_element(i.to_string().as_bytes()).0);
        }
        assert!(seen.len() > 500, "1000 元素应散布到多数寄存器");
    }

    #[test]
    fn estimate_error_within_bounds() {
        // 100k 唯一元素：HLL 误差 ~0.81% ⇒ 放宽到 ±5% 容忍小样本哈希偏差
        let mut blob = hll_blob();
        for i in 0..100_000u32 {
            let (idx, rho) = hash_element(i.to_string().as_bytes());
            if reg_get(&blob[4..], idx) < rho {
                reg_set(&mut blob[4..], idx, rho);
            }
        }
        let est = estimate(&blob[4..]) as f64;
        let err = (est - 100_000.0).abs() / 100_000.0;
        assert!(err < 0.05, "估计 {est} 误差 {err}");
    }

    #[test]
    fn merge_is_registerwise_max() {
        let mut a = hll_blob();
        let mut b = hll_blob();
        reg_set(&mut a[4..], 100, 5);
        reg_set(&mut b[4..], 100, 9);
        reg_set(&mut b[4..], 200, 3);
        let mut merged = vec![0u8; DENSE_BYTES];
        for (src, _) in [(&a, ()), (&b, ())] {
            for i in 0..REGISTERS {
                let r = reg_get(&src[4..], i);
                if r > reg_get(&merged, i) {
                    reg_set(&mut merged, i, r);
                }
            }
        }
        assert_eq!(reg_get(&merged, 100), 9);
        assert_eq!(reg_get(&merged, 200), 3);
    }

    #[test]
    fn empty_estimate_is_zero() {
        assert_eq!(estimate(&vec![0u8; DENSE_BYTES]), 0);
    }
}
