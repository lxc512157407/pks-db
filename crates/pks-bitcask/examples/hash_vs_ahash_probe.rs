//! A.7 后续画像：自研哈希（hash_key / hash_key_seeded）vs ahash 成本对拍。
//!
//! 裁决背景：GET 0.80x 差距的已定位瓶颈是名字表锁/值双拷贝/socket 写路径，
//! 哈希是陪跑项。本 example 用数字回答"蚊子腿到底几两"：
//! 键形态取 resp_p2_bench 的 13B 键（"bench:key:N"）+ RESP 真实 2B 键，
//! 各 1M 次纯函数调用（内联 sink 防优化器消去），报 ns/op。
//!
//! 同时对拍 ahash::AHasher::digest 的查找端到端（HashMap get），
//! 因为"换哈希"的真实收益要看探测链缩短，不只看函数本身。

use std::collections::HashMap;
use std::time::Instant;

use pks_bitcask::bitcask::index::{hash_key, hash_key_seeded};

const N: usize = 1_000_000;

#[inline(never)]
fn black_box_sink(h: u64) -> u64 {
    h.wrapping_mul(3)
}

fn bench(name: &str, keys: &[Vec<u8>], f: impl Fn(&[u8]) -> u64) -> f64 {
    let t = Instant::now();
    let mut sink = 0u64;
    for k in keys.iter().cycle().take(N) {
        sink = black_box_sink(sink ^ f(k));
    }
    std::hint::black_box(&sink);
    t.elapsed().as_nanos() as f64 / N as f64
}

fn main() {
    let keys13: Vec<Vec<u8>> = (0..10_000)
        .map(|i| format!("bench:key:{i}").into_bytes())
        .collect();
    let keys2: Vec<Vec<u8>> = (0..10_000).map(|i| b"kk".to_vec()).collect();
    // 固定种子对拍（运行时随机种子只改数值不改成本结构）
    let seed = 0x9E37_79B9_7F4A_7C15u64;

    println!("== 纯函数 ns/op（1M 次，10K 键池循环）==");
    for (tag, keys) in [("13B 键", &keys13), ("2B 键", &keys2)] {
        let ours_plain = bench("hash_key", keys, |k| hash_key(k));
        let ours_seeded = bench("hash_key_seeded", keys, |k| hash_key_seeded(k, seed));
        println!(
            "{tag}: 自研 hash_key {ours_plain:5.2} ns | 加种子(双雪崩) {ours_seeded:5.2} ns"
        );
    }

    // ahash/GxHash 对拍段已裁（2026-09-22 收口）：ahash/gxhash 未入
    // bitcask 依赖（对拍结论已沉淀，本探针保留自研 hash_key/hash_key_seeded
    // 与 std SipHash/DefaultHasher 参照——零外部依赖形态）。

    // SipHash 参照（std HashMap 默认 BuildHasher 的哈希函数本体）
    use std::hash::{DefaultHasher, Hasher};
    for (tag, keys) in [("13B 键", &keys13), ("2B 键", &keys2)] {
        let t = Instant::now();
        let mut sink = 0u64;
        for k in keys.iter().cycle().take(N) {
            let mut h = DefaultHasher::new();
            h.write(k);
            sink = black_box_sink(sink ^ h.finish());
        }
        std::hint::black_box(&sink);
        let d = t.elapsed().as_nanos() as f64 / N as f64;
        println!("{tag}: std SipHash13 {d:5.2} ns");
    }

    // 探测链质量：同分布 10K 键灌入槽位数组，报平均探测次数
    // （这是"换哈希"真正能改变的部分——雪崩质量决定碰撞率）
    let mask = (1u64 << 14) - 1;
    for (tag, keys) in [("13B 键", &keys13), ("2B 键", &keys2)] {
        for (hname, hf) in [
            ("自研", Box::new(move |k: &[u8]| hash_key_seeded(k, seed)) as Box<dyn Fn(&[u8]) -> u64>),
            ("SipHash", Box::new(move |k: &[u8]| {
                let mut h = DefaultHasher::new();
                h.write(k);
                h.finish()
            }) as Box<dyn Fn(&[u8]) -> u64>),
        ] {
            // 10K 键 / 16K 槽（负载因子 0.61），线性探测计数
            let mut slots = vec![u16::MAX; 1 << 14];
            let mut probes = 0usize;
            for (i, k) in keys.iter().enumerate() {
                let mut p = (hf(k) & mask) as usize;
                loop {
                    if slots[p] == u16::MAX {
                        slots[p] = i as u16;
                        break;
                    }
                    probes += 1;
                    p = (p + 1) & mask as usize;
                }
            }
            let avg = probes as f64 / keys.len() as f64;
            println!("{tag} 探测链({hname}): 平均额外探测 {avg:.3} 次/键（16K 槽/10K 键）");
        }
    }

    // == 抄作业：AES-NI 版（学 ahash 机理：seed 做 round key 参与压缩，
    //    消"事后补雪崩"；一条 aesdec ≈ 数轮乘法混合）。
    //    仅对拍小键 fast path（≤15B，覆盖 RESP 13B 键形态）；运行时检测指令集。
    #[target_feature(enable = "aes")]
    /// # Safety
    /// 仅在 `is_x86_feature_detected!("aes")` 为 true 时被调用（见下方 if 分支），
    /// 因此运行时有 AES-NI 支持；函数体内仅读取 `key[..n]`（n = key.len().min(15) ≤ 15，
    /// 不会越界），`_mm_loadu_si128` 读取的是长度 16 且已完全初始化的局部缓冲 `k`，
    /// 其余 intrinsics 仅在寄存器间运算，无指针解引用。
    unsafe fn aes_hash(key: &[u8], seed: u64) -> u64 {
        // SAFETY: 已确认运行时有 AES-NI；k 为 16 字节局部缓冲，所有字段在 _mm_loadu_si128
        // 读取前均已初始化；其余 intrinsics 仅做寄存器运算，不涉及裸指针解引用。
        unsafe {
        use std::arch::x86_64::*;
        let mut k = [0u8; 16];
        k[0] = key.len() as u8;
        let n = key.len().min(15);
        k[1..1 + n].copy_from_slice(&key[..n]);
        let x = _mm_loadu_si128(k.as_ptr() as *const __m128i);
        // 三个不同 round key（同 key 复用会削弱扩散，ahash 同样用多常量）
        let k1 = _mm_set_epi64x(seed as i64, P1 as i64);
        let k2 = _mm_set_epi64x(P2 as i64, seed.wrapping_add(1) as i64);
        let k3 = _mm_set_epi64x(seed.wrapping_mul(3) as i64, P1 as i64);
        let x = _mm_aesdec_si128(_mm_aesdec_si128(x, k1), k2);
        let x = _mm_xor_si128(_mm_aesdeclast_si128(x, k3), k1);
        _mm_cvtsi128_si64(x) as u64
        }
    }
    const P1: u64 = 0x9E37_79B9_7F4A_7C15;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;

    if std::arch::is_x86_feature_detected!("aes") {
        for (tag, keys) in [("13B 键", &keys13), ("2B 键", &keys2)] {
            let t = Instant::now();
            let mut sink = 0u64;
            for k in keys.iter().cycle().take(N) {
                // SAFETY: 本分支由 is_x86_feature_detected!("aes") 守护，aes_hash 要求的 AES-NI 运行时已确认。
                sink = black_box_sink(sink ^ unsafe { aes_hash(k, seed) });
            }
            std::hint::black_box(&sink);
            let d = t.elapsed().as_nanos() as f64 / N as f64;
            println!("{tag}: 自研AES版(seed做round key) {d:5.2} ns");
        }
        // 探测链质量核验（AES 版 vs 自研 vs ahash 同口径）
        let mask2 = mask;
        for (hname, hf) in [
            // SAFETY: 此闭包内的 aes_hash 调用处于 is_x86_feature_detected!("aes") 守护分支，AES-NI 运行时已确认。
            ("自研AES版", Box::new(move |k: &[u8]| unsafe { aes_hash(k, seed) })
                as Box<dyn Fn(&[u8]) -> u64>),
        ] {
            let mut slots = vec![u16::MAX; 1 << 14];
            let mut probes = 0usize;
            for (i, k) in keys13.iter().enumerate() {
                let mut p = (hf(k) & mask2) as usize;
                loop {
                    if slots[p] == u16::MAX {
                        slots[p] = i as u16;
                        break;
                    }
                    probes += 1;
                    p = (p + 1) & mask2 as usize;
                }
            }
            let avg = probes as f64 / keys13.len() as f64;
            println!("13B 键 探测链({hname}): 平均额外探测 {avg:.3} 次/键");
        }
    } else {
        println!("（本机无 AES-NI，跳过 AES 版对拍）");
    }

    // == 抄作业 v2：lean 合并折叠版。AES 版失败教训：慢不在指令而在**结构**——
    //    自研 6.5ns 本体里一整轮 fmix64 雪崩就是 ~4ns 串行乘法延迟链，
    //    _seeded 再补一轮雪崩又 +2.4ns。ahash 小键路径只做一次合并折叠：
    //    两个非对齐 u64 直读 + seed 进首轮乘法，不做完整雪崩。
    #[inline(always)]
    fn lean_hash(key: &[u8], seed: u64) -> u64 {
        let len = key.len();
        debug_assert!(len > 0 && len <= 16);
        let (a, b) = if len >= 8 {
            // 两段 8B 读：[0..8] 与 [len-8..len]（重叠也界内，免缓冲拷贝——学 ahash）
            let a = u64::from_le_bytes(key[0..8].try_into().unwrap());
            let b = u64::from_le_bytes(key[len - 8..len].try_into().unwrap());
            (a, b)
        } else {
            let mut buf = [0u8; 8];
            buf[..len].copy_from_slice(key);
            (u64::from_le_bytes(buf), (len as u64).wrapping_mul(P2))
        };
        // 单次合并折叠：seed 首轮参与压缩（而非事后补雪崩）
        let h = (a ^ seed).wrapping_mul(P1) ^ b.wrapping_mul(P2) ^ ((len as u64) << 56);
        h.wrapping_mul(P1).rotate_left(31) ^ h
    }

    for (tag, keys) in [("13B 键", &keys13), ("2B 键", &keys2)] {
        let t = Instant::now();
        let mut sink = 0u64;
        for k in keys.iter().cycle().take(N) {
            sink = black_box_sink(sink ^ lean_hash(k, seed));
        }
        std::hint::black_box(&sink);
        let d = t.elapsed().as_nanos() as f64 / N as f64;
        println!("{tag}: 自研lean版(单次合并折叠) {d:5.2} ns");
    }
    // 探测链质量核验（分布不能塌——这是"能不能不上完整雪崩"的判据）
    {
        let mut slots = vec![u16::MAX; 1 << 14];
        let mut probes = 0usize;
        for (i, k) in keys13.iter().enumerate() {
            let mut p = (lean_hash(k, seed) & mask) as usize;
            loop {
                if slots[p] == u16::MAX {
                    slots[p] = i as u16;
                    break;
                }
                probes += 1;
                p = (p + 1) & mask as usize;
            }
        }
        let avg = probes as f64 / keys13.len() as f64;
        println!("13B 键 探测链(自研lean版): 平均额外探测 {avg:.3} 次/键");
    }

    // 端到端参照：std HashMap<SipHash> 的 get 成本（ahash/GxHash 对拍段
    // 已随依赖裁剪移除，见上方收口注释）
    let mut std_map: HashMap<Vec<u8>, u64> = HashMap::new();
    for (i, k) in keys13.iter().enumerate() {
        std_map.insert(k.clone(), i as u64);
    }
    let std_get = || std_map.get(&keys13[7]).map(|v| *v as usize).unwrap_or(0);
    for (name, mut do_get) in [
        ("std HashMap(SipHash)", Box::new(std_get) as Box<dyn FnMut() -> usize>),
    ] {
        let t = Instant::now();
        let mut sink = 0usize;
        for i in 0..N {
            sink = sink.wrapping_add(do_get() + (i & 7));
        }
        std::hint::black_box(&sink);
        let d = t.elapsed().as_nanos() as f64 / N as f64;
        println!("端到端 {name} get: {d:5.2} ns（单键热路径）");
    }
}
