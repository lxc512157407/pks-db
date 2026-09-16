//! 哈希碰撞攻击测试 - 寻找哈希函数弱点
//!
//! **攻击策略**：
//! 1. 构造碰撞输入 - 寻找hash(a) == hash(b)但a != b的情况
//! 2. 分布分析 - 检测哈希分布不均匀
//! 3. 极端输入 - 空值、超长、重复模式
//! 4. 性能攻击 - 触发最坏情况

use pks_db::storage::bitcask::index::hash_key;
use std::collections::HashMap;

// ============================================================================
// 攻击1: 碰撞检测
// ============================================================================

#[test]
fn attack_find_hash_collisions() {
    // 攻击点：尝试找到hash碰撞
    let mut seen: HashMap<u64, String> = HashMap::new();
    let mut collisions = Vec::new();

    // 生成大量key，检测碰撞
    for i in 0..100000 {
        let key = format!("key_{:06}", i);
        let hash = hash_key(key.as_bytes());

        if let Some(existing_key) = seen.get(&hash) {
            if existing_key != &key {
                collisions.push((existing_key.clone(), key, hash));
            }
        } else {
            seen.insert(hash, key);
        }
    }

    println!("在100000个key中发现{}个碰撞", collisions.len());

    // 打印碰撞详情
    for (k1, k2, hash) in collisions.iter().take(5) {
        println!("碰撞: '{}' 和 '{}' -> hash={}", k1, k2, hash);
    }

    // 碰撞率应该非常低
    let collision_rate = collisions.len() as f64 / 100000.0;
    println!("碰撞率: {:.6}%", collision_rate * 100.0);

    // 如果碰撞率超过0.01%，可能是哈希函数问题
    assert!(
        collision_rate < 0.0001,
        "碰撞率过高: {:.6}%",
        collision_rate * 100.0
    );
}

#[test]
fn attack_numeric_key_distribution() {
    // 攻击点：数值key的分布是否均匀
    let mut bucket_counts = vec![0u64; 100];

    for i in 0i64..100000 {
        let key = i.to_le_bytes();
        let hash = hash_key(&key);
        let bucket = (hash % 100) as usize;
        bucket_counts[bucket] += 1;
    }

    // 计算分布均匀性
    let expected = 1000.0; // 100000 / 100
    let chi_square: f64 = bucket_counts
        .iter()
        .map(|&count| {
            let diff = count as f64 - expected;
            diff * diff / expected
        })
        .sum();

    println!("卡方统计量: {}", chi_square);
    println!(
        "最小桶: {}, 最大桶: {}",
        bucket_counts.iter().min().unwrap(),
        bucket_counts.iter().max().unwrap()
    );

    // 卡方值应该在合理范围内（自由度99，95%置信区间约120-140）
    // 如果太大说明分布不均匀
    if chi_square > 200.0 {
        println!("警告：哈希分布可能不均匀，卡方值过高");
    }
}

// ============================================================================
// 攻击2: 极端输入
// ============================================================================

#[test]
fn attack_empty_key_consistency() {
    // 攻击点：空key应该总是返回相同值
    let hash1 = hash_key(b"");
    let hash2 = hash_key(b"");
    let hash3 = hash_key(b"");

    assert_eq!(hash1, hash2);
    assert_eq!(hash2, hash3);

    // 空key不应该返回0（哨兵值）
    assert_ne!(hash1, 0, "空key不应返回0");

    println!("空key哈希值: {:016x}", hash1);
}

#[test]
fn attack_single_byte_all_values() {
    // 攻击点：单字节所有256种可能的分布
    let mut hashes = Vec::new();

    for b in 0..=255u8 {
        let hash = hash_key(&[b]);
        hashes.push(hash);
    }

    // 检测是否有重复
    let mut seen = std::collections::HashSet::new();
    let mut duplicates = 0;

    for hash in &hashes {
        if !seen.insert(hash) {
            duplicates += 1;
        }
    }

    println!("单字节256种输入，发现{}个重复哈希", duplicates);

    // 应该没有重复
    assert_eq!(duplicates, 0, "单字节输入不应有哈希重复");
}

#[test]
fn attack_avalanche_effect_detailed() {
    // 攻击点：详细测试雪崩效应
    let base_key = b"test_key_for_avalanche";
    let base_hash = hash_key(base_key);

    let mut total_diff_bits = 0;
    let mut tests = 0;

    // 翻转每个bit
    for byte_idx in 0..base_key.len() {
        for bit_idx in 0..8 {
            let mut modified = base_key.to_vec();
            modified[byte_idx] ^= 1 << bit_idx;

            let modified_hash = hash_key(&modified);
            let xor = base_hash ^ modified_hash;
            let diff_bits = xor.count_ones();

            total_diff_bits += diff_bits;
            tests += 1;
        }
    }

    let avg_diff = total_diff_bits as f64 / tests as f64;
    println!("平均差异bit数: {:.2} / 64", avg_diff);

    // 理想情况下，1bit差异应导致约50%的输出bit差异（32bit）
    // 允许一定范围
    assert!(
        avg_diff > 20.0,
        "雪崩效应不足：平均只有{:.2}bit差异",
        avg_diff
    );
    assert!(avg_diff < 44.0, "雪崩效应过强：平均{:.2}bit差异", avg_diff);
}

// ============================================================================
// 攻击3: 性能攻击
// ============================================================================

#[test]
fn attack_worst_case_performance() {
    // 攻击点：检测最坏情况性能
    let start = std::time::Instant::now();

    // 100万次哈希计算
    for i in 0..1_000_000 {
        let key = format!("performance_test_key_{}", i);
        let _ = hash_key(key.as_bytes());
    }

    let duration = start.elapsed();
    println!("100万次哈希计算耗时: {:?}", duration);

    // 应该在合理时间内完成（比如1秒）
    assert!(duration.as_secs() < 5, "哈希计算过慢: {:?}", duration);
}

#[test]
fn attack_long_key_performance() {
    // 攻击点：长key的性能
    let long_key = vec![b'X'; 1_000_000]; // 1MB

    let start = std::time::Instant::now();
    let hash = hash_key(&long_key);
    let duration = start.elapsed();

    println!("1MB key哈希计算耗时: {:?}", duration);
    println!("哈希值: {:016x}", hash);

    // 应该在合理时间内完成
    assert!(
        duration.as_millis() < 100,
        "长key哈希计算过慢: {:?}",
        duration
    );
}

// ============================================================================
// 攻击4: 模式检测
// ============================================================================

#[test]
fn attack_sequential_keys() {
    // 攻击点：顺序key是否产生规律性哈希
    let mut hashes = Vec::new();

    for i in 0i64..1000 {
        let key = i.to_le_bytes();
        let hash = hash_key(&key);
        hashes.push(hash);
    }

    // 检测是否有连续递增/递减模式
    let mut increasing = 0;
    let mut decreasing = 0;

    for i in 1..hashes.len() {
        if hashes[i] > hashes[i - 1] {
            increasing += 1;
        } else if hashes[i] < hashes[i - 1] {
            decreasing += 1;
        }
    }

    println!("顺序key: {}个递增，{}个递减", increasing, decreasing);

    // 不应该有明显的方向性偏差
    let ratio = increasing as f64 / decreasing as f64;
    assert!(
        ratio > 0.8 && ratio < 1.2,
        "顺序key哈希有方向性偏差: {}",
        ratio
    );
}

#[test]
fn attack_repeated_pattern_keys() {
    // 攻击点：重复模式key的分布
    let patterns = vec!["aaaa", "abab", "abcd", "aaaa_bbbb"];

    for pattern in patterns {
        let mut hashes = Vec::new();

        for i in 0..100 {
            let key = format!("{}_{:04}", pattern, i);
            let hash = hash_key(key.as_bytes());
            hashes.push(hash);
        }

        // 计算方差（f64 累加：u64 求和 100 个均匀分布哈希必溢出）
        let mean = hashes.iter().map(|&h| h as f64).sum::<f64>() / hashes.len() as f64;
        let variance = hashes
            .iter()
            .map(|&h| {
                let diff = h as f64 - mean;
                diff * diff
            })
            .sum::<f64>()
            / hashes.len() as f64;

        println!("模式 '{}': 方差={:.2}", pattern, variance);

        // 方差应该足够大（避免聚集）
        assert!(variance > 1e10, "模式 '{}' 的哈希分布过于集中", pattern);
    }
}

// ============================================================================
// 攻击5: 特殊值
// ============================================================================

#[test]
fn attack_zero_filled_keys() {
    // 攻击点：全零key
    let key1 = vec![0u8; 8];
    let key2 = vec![0u8; 16];
    let key3 = vec![0u8; 32];

    let hash1 = hash_key(&key1);
    let hash2 = hash_key(&key2);
    let hash3 = hash_key(&key3);

    // 不同长度的全零key应该产生不同哈希
    assert_ne!(hash1, hash2, "不同长度全零key应产生不同哈希");
    assert_ne!(hash2, hash3);

    println!(
        "全零key: 8字节={:016x}, 16字节={:016x}, 32字节={:016x}",
        hash1, hash2, hash3
    );
}

#[test]
fn attack_max_value_keys() {
    // 攻击点：最大值key
    let key1 = vec![0xFFu8; 8];
    let key2 = vec![0xFFu8; 16];
    let key3 = vec![0xFFu8; 32];

    let hash1 = hash_key(&key1);
    let hash2 = hash_key(&key2);
    let hash3 = hash_key(&key3);

    assert_ne!(hash1, hash2);
    assert_ne!(hash2, hash3);

    println!(
        "全0xFF key: 8字节={:016x}, 16字节={:016x}, 32字节={:016x}",
        hash1, hash2, hash3
    );
}

#[test]
fn attack_alternating_pattern() {
    // 攻击点：交替模式key
    let key1 = [0xAA, 0x55].repeat(4); // 10101010 01010101
    let key2 = [0x55, 0xAA].repeat(4); // 01010101 10101010

    let hash1 = hash_key(&key1);
    let hash2 = hash_key(&key2);

    // 这两个key只差1bit（翻转第一个字节的最高位），哈希应该完全不同
    let xor = hash1 ^ hash2;
    let diff_bits = xor.count_ones();

    println!(
        "交替模式: hash1={:016x}, hash2={:016x}, 差异bit={}",
        hash1, hash2, diff_bits
    );

    // 雪崩效应要求差异bit足够多
    assert!(diff_bits > 10, "交替模式的雪崩效应不足: {}bit", diff_bits);
}

// ============================================================================
// 攻击6: 综合统计
// ============================================================================

#[test]
fn attack_comprehensive_statistics() {
    // 攻击点：全面统计分析
    let mut all_hashes = Vec::new();

    // 生成10000个不同key
    for i in 0..10000 {
        let key = format!("statistical_test_{:06}", i);
        let hash = hash_key(key.as_bytes());
        all_hashes.push(hash);
    }

    // 统计
    let min = *all_hashes.iter().min().unwrap();
    let max = *all_hashes.iter().max().unwrap();
    let sum: u128 = all_hashes.iter().map(|&h| h as u128).sum();
    let mean = sum as f64 / all_hashes.len() as f64;

    // 方差
    let variance: f64 = all_hashes
        .iter()
        .map(|&h| {
            let diff = h as f64 - mean;
            diff * diff
        })
        .sum::<f64>()
        / all_hashes.len() as f64;

    // 检测bit分布
    let mut bit_counts = vec![0u64; 64];
    for hash in &all_hashes {
        for bit in 0..64 {
            if (hash >> bit) & 1 == 1 {
                bit_counts[bit] += 1;
            }
        }
    }

    let expected_bit_count = all_hashes.len() as f64 / 2.0;
    let bit_chi_square: f64 = bit_counts
        .iter()
        .map(|&count| {
            let diff = count as f64 - expected_bit_count;
            diff * diff / expected_bit_count
        })
        .sum();

    println!("=== 哈希函数统计分析 ===");
    println!("样本数: {}", all_hashes.len());
    println!("最小值: {:016x}", min);
    println!("最大值: {:016x}", max);
    println!("平均值: {:.2}", mean);
    println!("方差: {:.2}", variance);
    println!("标准差: {:.2}", variance.sqrt());
    println!("bit分布卡方值: {}", bit_chi_square);

    // 验证分布质量
    assert!(variance > 1e10, "方差过小，分布过于集中");
    assert!(
        bit_chi_square < 200.0,
        "bit分布不均匀，卡方值过高: {}",
        bit_chi_square
    );
}
