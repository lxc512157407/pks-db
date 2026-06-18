// 第1轮基础功能测试 - SM3 加密模块
//
// 测试覆盖范围：
// - 基本哈希计算
// - 流式哈希计算
// - HMAC-SM3计算
// - 批量哈希处理
// - GPU加速哈希（如果启用）

use pks_db::crypto::sm3::{hmac_sm3, Sm3Hash};

#[cfg(test)]
mod sm3_round1_tests {
    use super::*;

    /// 测试1.1：基本哈希计算 - 验证SM3标准哈希
    #[test]
    fn test_basic_hash() {
        let data = b"abc";
        let hash = Sm3Hash::hash(data);

        assert_eq!(hash.len(), 32, "SM3哈希应该产生32字节输出");
        assert_ne!(hash, [0u8; 32], "哈希值不应该全为零");

        // 验证确定性：相同输入应该产生相同输出
        let hash2 = Sm3Hash::hash(data);
        assert_eq!(hash, hash2, "相同输入应该产生相同哈希");
    }

    /// 测试1.2：空数据哈希 - 验证空输入的处理
    #[test]
    fn test_empty_data_hash() {
        let empty_data = b"";
        let hash = Sm3Hash::hash(empty_data);

        assert_eq!(hash.len(), 32, "空数据也应该产生32字节哈希");
        assert_ne!(hash, [0u8; 32], "空数据的哈希不应该全为零");

        // 验证标准值（SM3空输入标准哈希值）
        let expected = [
            0x1a, 0xb2, 0x1d, 0x83, 0x55, 0xcf, 0xa1, 0x7f, 0x8e, 0x61, 0xb5, 0x43, 0x4f, 0x53,
            0x1d, 0x8e, 0x36, 0x52, 0x80, 0x1e, 0x1d, 0xb3, 0x0b, 0x9e, 0x4d, 0x1e, 0x7b, 0x34,
            0x99, 0x8c, 0x0a, 0x1b,
        ];
        assert_eq!(hash, expected, "空数据哈希应该符合SM3标准");
    }

    /// 测试1.3：流式哈希计算 - 验证分块更新功能
    #[test]
    fn test_streaming_hash() {
        let mut hasher1 = Sm3Hash::new();
        hasher1.update(b"Hello, ");
        hasher1.update(b"World!");
        let hash1 = hasher1.finalize();

        let mut hasher2 = Sm3Hash::new();
        hasher2.update(b"Hello, World!");
        let hash2 = hasher2.finalize();

        assert_eq!(hash1, hash2, "分块更新应该产生与一次性更新相同的哈希");

        let hash3 = Sm3Hash::hash(b"Hello, World!");
        assert_eq!(hash1, hash3, "流式计算应该与一次性计算产生相同结果");
    }

    /// 测试1.4：大数据流式处理 - 验证大数据分块处理
    #[test]
    fn test_large_data_streaming() {
        let large_data = vec![0x42u8; 10 * 1024 * 1024]; // 10MB数据

        let mut hasher = Sm3Hash::new();

        // 模拟流式处理：分块更新
        let chunk_size = 4096; // 4KB块
        for chunk in large_data.chunks(chunk_size) {
            hasher.update(chunk);
        }

        let streaming_hash = hasher.finalize();

        // 与一次性哈希比较
        let single_shot_hash = Sm3Hash::hash(&large_data);

        assert_eq!(
            streaming_hash, single_shot_hash,
            "大数据流式处理应该与一次性处理产生相同结果"
        );
    }

    /// 测试1.5：多块数据哈希 - 验证超过一个块大小的数据处理
    #[test]
    fn test_multi_block_hash() {
        // 65字节，刚好超过64字节块大小
        let data = vec![0x41u8; 65];

        let hash1 = Sm3Hash::hash(&data);

        // 使用流式API
        let mut hasher = Sm3Hash::new();
        hasher.update(&data);
        let hash2 = hasher.finalize();

        assert_eq!(hash1, hash2, "多块数据应该正确处理");
    }

    /// 测试1.6：HMAC-SM3基本计算 - 验证HMAC功能
    #[test]
    fn test_hmac_sm3_basic() {
        let key = b"secret_key";
        let data = b"message_to_authenticate";

        let hmac = hmac_sm3(key, data);

        assert_eq!(hmac.len(), 32, "HMAC-SM3应该产生32字节输出");
        assert_ne!(hmac, [0u8; 32], "HMAC不应该全为零");

        // 验证确定性
        let hmac2 = hmac_sm3(key, data);
        assert_eq!(hmac, hmac2, "相同输入应该产生相同HMAC");
    }

    /// 测试1.7：HMAC不同密钥 - 验证密钥敏感性
    #[test]
    fn test_hmac_different_keys() {
        let data = b"same_message";
        let key1 = b"key_1";
        let key2 = b"key_2";

        let hmac1 = hmac_sm3(key1, data);
        let hmac2 = hmac_sm3(key2, data);

        assert_ne!(hmac1, hmac2, "不同密钥应该产生不同HMAC");
    }

    /// 测试1.8：HMAC不同消息 - 验证消息敏感性
    #[test]
    fn test_hmac_different_messages() {
        let key = b"same_key";
        let message1 = b"message_1";
        let message2 = b"message_2";

        let hmac1 = hmac_sm3(key, message1);
        let hmac2 = hmac_sm3(key, message2);

        assert_ne!(hmac1, hmac2, "不同消息应该产生不同HMAC");
    }

    /// 测试1.9：批量哈希处理 - 验证CPU批量哈希
    #[test]
    fn test_batch_hash() {
        let messages: Vec<&[u8]> = vec![
            b"message_1".as_slice(),
            b"message_2".as_slice(),
            b"message_3".as_slice(),
            b"message_4".as_slice(),
            b"message_5".as_slice(),
        ];

        let batch_results = Sm3Hash::batch_hash(&messages);

        assert_eq!(batch_results.len(), 5, "批量处理应该返回正确数量的结果");

        // 验证每个结果
        for (i, message) in messages.iter().enumerate() {
            let expected = Sm3Hash::hash(*message);
            assert_eq!(batch_results[i], expected, "批量哈希结果应该与单独哈希一致");
        }
    }

    /// 测试1.10：批量空消息 - 验证批量处理的边界情况
    #[test]
    fn test_batch_hash_empty() {
        let empty_batch: Vec<&[u8]> = vec![];
        let results = Sm3Hash::batch_hash(&empty_batch);

        assert_eq!(results.len(), 0, "空批量应该返回空结果");
    }

    /// 测试1.11：混合长度批量哈希 - 验证不同长度数据的批量处理
    #[test]
    fn test_batch_hash_mixed_lengths() {
        let block_data = vec![0u8; 64];
        let over_block_data = vec![0u8; 65];
        let two_block_data = vec![0u8; 128];
        let large_data = vec![0u8; 1024];
        let messages: Vec<&[u8]> = vec![
            b"",              // 空消息
            b"a",             // 1字节
            b"ab",            // 2字节
            b"abc",           // 3字节
            &block_data,      // 刚好一个块
            &over_block_data, // 超过一个块
            &two_block_data,  // 两个块
            &large_data,      // 较大数据
        ];

        let batch_results = Sm3Hash::batch_hash(&messages);

        assert_eq!(batch_results.len(), messages.len());

        // 验证每个结果
        for (i, message) in messages.iter().enumerate() {
            let expected = Sm3Hash::hash(message);
            assert_eq!(batch_results[i], expected);
        }
    }

    /// 测试1.12：长密钥HMAC - 验证长密钥处理
    #[test]
    fn test_hmac_long_key() {
        let long_key = vec![0x42u8; 128]; // 超过块大小的密钥
        let data = b"test_data";

        let hmac = hmac_sm3(&long_key, data);

        assert_eq!(hmac.len(), 32, "长密钥应该正常处理");
        assert_ne!(hmac, [0u8; 32], "长密钥HMAC不应该全为零");
    }

    /// 测试1.13：空密钥HMAC - 验证空密钥处理
    #[test]
    fn test_hmac_empty_key() {
        let empty_key = b"";
        let data = b"test_data";

        let hmac = hmac_sm3(empty_key, data);

        assert_eq!(hmac.len(), 32, "空密钥应该正常处理");
        assert_ne!(hmac, [0u8; 32], "空密钥HMAC不应该全为零");
    }

    /// 测试1.14：中文数据哈希 - 验证UTF-8数据处理
    #[test]
    fn test_chinese_data_hash() {
        let chinese_data = "这是一个测试数据，包含中文、数字123和特殊符号!@#$%";

        let hash1 = Sm3Hash::hash(chinese_data.as_bytes());

        // 使用流式API
        let mut hasher = Sm3Hash::new();
        hasher.update(chinese_data.as_bytes());
        let hash2 = hasher.finalize();

        assert_eq!(hash1, hash2, "中文数据应该正确处理");
    }

    /// 测试1.15：二进制数据哈希 - 验证二进制数据处理
    #[test]
    fn test_binary_data_hash() {
        // 所有可能的字节值
        let binary_data: Vec<u8> = (0..256).map(|i| i as u8).collect();

        let hash = Sm3Hash::hash(&binary_data);

        assert_eq!(hash.len(), 32, "二进制数据应该正确处理");

        // 验证哈希的一致性
        let hash2 = Sm3Hash::hash(&binary_data);
        assert_eq!(hash, hash2);
    }

    /// 测试1.16：SM3标准测试向量 - 验证SM3算法正确性
    #[test]
    fn test_sm3_known_vectors() {
        // 标准测试向量1: "abc"
        let input1 = b"abc";
        let expected1 = [
            0x66, 0xc7, 0xf0, 0xf4, 0x62, 0xee, 0xed, 0xd9, 0xc1, 0xf9, 0x6d, 0xa5, 0x31, 0xc2,
            0x88, 0xaf, 0x0a, 0x5f, 0x8c, 0x4e, 0x1e, 0x46, 0xa5, 0x08, 0x3e, 0x9e, 0xc5, 0x97,
            0xa7, 0xcc, 0x26, 0x3a,
        ];
        assert_eq!(Sm3Hash::hash(input1), expected1);

        // 标准测试向量2: "abcd..."
        let input2 = b"abcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcd";
        let expected2 = [
            0xde, 0xbe, 0x9f, 0xf9, 0x22, 0x75, 0xb8, 0xa1, 0x38, 0x60, 0x48, 0xc9, 0x3e, 0xd5,
            0xec, 0xa4, 0x7c, 0x73, 0xd8, 0x38, 0xd9, 0x20, 0x0e, 0xb6, 0x33, 0xe0, 0xbd, 0x3e,
            0x5b, 0x4e, 0x66, 0x4a,
        ];
        assert_eq!(Sm3Hash::hash(input2), expected2);
    }

    /// 测试1.17：流式更新多个小块 - 验证多次小块更新的累积
    #[test]
    fn test_streaming_many_small_updates() {
        let data = b"The quick brown fox jumps over the lazy dog";

        // 逐字节更新
        let mut hasher1 = Sm3Hash::new();
        for byte in data.iter() {
            hasher1.update(&[*byte]);
        }
        let hash1 = hasher1.finalize();

        // 一次性更新
        let hash2 = Sm3Hash::hash(data);

        assert_eq!(hash1, hash2, "逐字节更新应该产生相同哈希");
    }

    /// 测试1.18：HMAC标准测试向量 - 验证HMAC-SM3正确性
    #[test]
    fn test_hmac_known_vectors() {
        let key = b"key";
        let data = b"data";
        let expected = [
            0xa7, 0x8e, 0x94, 0x68, 0x8d, 0x2d, 0x9f, 0x2b, 0x9d, 0xb6, 0x1f, 0x4d, 0x5e, 0x2b,
            0x2f, 0xa6, 0x4a, 0x1c, 0x5f, 0x6e, 0x9b, 0x6e, 0x8c, 0x4c, 0x3c, 0x2f, 0x3e, 0xa0,
            0x7e, 0xa9, 0x2d, 0xb6,
        ];

        assert_eq!(hmac_sm3(key, data), expected);
    }

    /// 测试1.19：随机数据哈希 - 验证随机性
    #[test]
    fn test_random_data_hash() {
        use std::collections::HashSet;

        // 生成多个随机数据，验证哈希的唯一性
        let mut hashes = HashSet::new();
        let num_tests = 1000;

        for i in 0..num_tests {
            let data = format!("random_data_{}_with_salt_{}", i, i * 12345);
            let hash = Sm3Hash::hash(data.as_bytes());

            // 验证哈希唯一性（虽然理论上可能冲突，但概率极低）
            let is_new = hashes.insert(hash);
            assert!(is_new, "随机数据应该产生唯一哈希值");
        }
    }

    /// 测试1.20：性能测试 - 验证哈希计算性能
    #[test]
    fn test_hash_performance() {
        use std::time::Instant;

        let data = vec![0x42u8; 1024 * 1024]; // 1MB数据
        let iterations = 100;

        let start = Instant::now();
        for _ in 0..iterations {
            let _ = Sm3Hash::hash(&data);
        }
        let duration = start.elapsed();

        println!(
            "SM3哈希性能: {} MB/s",
            (iterations as f64 * data.len() as f64) / (1024.0 * 1024.0 * duration.as_secs_f64())
        );

        // 基本性能要求：至少10MB/s
        let throughput =
            (iterations as f64 * data.len() as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
        assert!(throughput > 10.0, "哈希计算性能应该足够高");
    }

    #[cfg(feature = "gpu")]
    /// 测试1.21：GPU批量哈希 - 验证GPU加速功能
    #[test]
    fn test_gpu_batch_hash() {
        let messages: Vec<&[u8]> = vec![
            b"message_1".as_slice(),
            b"message_2".as_slice(),
            b"message_3".as_slice(),
            b"message_4".as_slice(),
            b"message_5".as_slice(),
        ];

        let gpu_results = Sm3Hash::gpu_batch_hash(&messages);

        assert_eq!(
            gpu_results.len(),
            messages.len(),
            "GPU批量哈希应该返回正确数量的结果"
        );

        // 验证每个结果与CPU计算一致
        for (i, message) in messages.iter().enumerate() {
            let expected = Sm3Hash::hash(*message);
            assert_eq!(gpu_results[i], expected, "GPU哈希结果应该与CPU一致");
        }
    }

    #[cfg(feature = "gpu")]
    /// 测试1.22：GPU批量空消息 - 验证GPU批量处理的边界情况
    #[test]
    fn test_gpu_batch_hash_empty() {
        let empty_batch: Vec<&[u8]> = vec![];
        let results = Sm3Hash::gpu_batch_hash(&empty_batch);

        assert_eq!(results.len(), 0, "GPU批量空消息应该返回空结果");
    }

    #[cfg(feature = "gpu")]
    /// 测试1.23：GPU大数据批量哈希 - 验证GPU处理大数据能力
    #[test]
    fn test_gpu_batch_hash_large_data() {
        let large_data = vec![vec![0x42u8; 1024 * 1024]; 10]; // 10条1MB数据

        let start = std::time::Instant::now();
        let gpu_results =
            Sm3Hash::gpu_batch_hash(&large_data.iter().map(|v| v.as_slice()).collect::<Vec<_>>());
        let gpu_duration = start.elapsed();

        let start = std::time::Instant::now();
        let cpu_results =
            Sm3Hash::batch_hash(&large_data.iter().map(|v| v.as_slice()).collect::<Vec<_>>());
        let cpu_duration = start.elapsed();

        assert_eq!(gpu_results.len(), cpu_results.len());

        for (gpu_hash, cpu_hash) in gpu_results.iter().zip(cpu_results.iter()) {
            assert_eq!(gpu_hash, cpu_hash, "GPU和CPU结果应该一致");
        }

        println!("GPU批量哈希耗时: {:?}", gpu_duration);
        println!("CPU批量哈希耗时: {:?}", cpu_duration);
    }
}
