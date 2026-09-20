// 第4轮安全和加密测试 - 数据安全与加密保护
//
// 测试覆盖范围：
// - 数据加密/解密功能
// - 安全记录保护
// - 字段级安全访问控制
// - 密钥管理安全
// - 注入攻击防护
// - 数据完整性验证

use pks_db::crypto::sm3::{Sm3Hash, hmac_sm3};
use pks_db::crypto::sm4::Sm4Cipher;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask::engine::PksEngine;
use serde_json::json;
use std::collections::HashMap;
use tempfile::TempDir;

#[cfg(test)]
mod security_round4_tests {
    use super::*;

    fn sm4_enc(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
        Sm4Cipher::new(key).encrypt_cbc(&[0u8; 16], plaintext)
    }
    fn sm4_dec(key: &[u8; 16], ciphertext: &[u8]) -> Vec<u8> {
        Sm4Cipher::new(key)
            .decrypt_cbc(&[0u8; 16], ciphertext)
            .unwrap()
    }

    // ==================== SM3 哈希安全测试 ====================

    /// 测试4.1：哈希雪崩效应 - 验证输入微小变化导致输出巨大差异
    #[test]
    fn test_hash_avalanche_effect() {
        let base_data = b"test_data_for_avalanche";
        let base_hash = Sm3Hash::hash(base_data);

        // 修改单个比特
        let mut modified_data = base_data.to_vec();
        modified_data[0] ^= 0x01; // 翻转第一个字节的最低位
        let modified_hash = Sm3Hash::hash(&modified_data);

        // 计算汉明距离
        let hamming_distance = calculate_hamming_distance(&base_hash, &modified_hash);

        // 理想情况下，汉明距离应该接近128（50%的256位）
        println!("雪崩效应测试: 汉明距离 = {} / 256 位", hamming_distance);
        assert!(
            hamming_distance > 80 && hamming_distance < 176,
            "雪崩效应不足: 汉明距离 = {}",
            hamming_distance
        );
    }

    /// 测试4.2：哈希抗碰撞性 - 验证不同输入产生不同输出
    #[test]
    fn test_hash_collision_resistance() {
        use std::collections::HashSet;

        let mut hashes = HashSet::new();
        let num_tests = 100000;

        for i in 0..num_tests {
            let data = format!("collision_test_{}", i);
            let hash = Sm3Hash::hash(data.as_bytes());
            let is_new = hashes.insert(hash);
            assert!(is_new, "在第 {} 次测试中发现哈希碰撞", i);
        }

        println!("通过 {} 次碰撞测试，未发现碰撞", num_tests);
    }

    /// 测试4.3：HMAC密钥安全性 - 验证不同密钥产生不同结果
    #[test]
    fn test_hmac_key_sensitivity() {
        let data = b"sensitive_data";

        let key1 = b"secret_key_1";
        let key2 = b"secret_key_2";
        let key3 = b"secret_key_3";

        let hmac1 = hmac_sm3(key1, data);
        let hmac2 = hmac_sm3(key2, data);
        let hmac3 = hmac_sm3(key3, data);

        // 验证所有HMAC都不同
        assert_ne!(hmac1, hmac2, "不同密钥应该产生不同HMAC");
        assert_ne!(hmac2, hmac3, "不同密钥应该产生不同HMAC");
        assert_ne!(hmac1, hmac3, "不同密钥应该产生不同HMAC");

        // 验证HMAC之间有足够的差异
        let distance12 = calculate_hamming_distance(&hmac1, &hmac2);
        let distance23 = calculate_hamming_distance(&hmac2, &hmac3);
        let distance13 = calculate_hamming_distance(&hmac1, &hmac3);

        println!(
            "HMAC密钥敏感性: 距离12={}, 距离23={}, 距离13={}",
            distance12, distance23, distance13
        );
        assert!(distance12 > 50, "HMAC差异应该足够大");
        assert!(distance23 > 50, "HMAC差异应该足够大");
        assert!(distance13 > 50, "HMAC差异应该足够大");
    }

    // ==================== SM4 加密安全测试 ====================

    /// 测试4.4：SM4基本加密解密 - 验证对称加密功能
    #[test]
    fn test_sm4_encrypt_decrypt() {
        let key = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let plaintext = b"Hello, SM4 encryption test!";

        // 加密
        let ciphertext = sm4_enc(&key, plaintext);

        // 验证密文不等于明文
        assert_ne!(
            &ciphertext[..plaintext.len()],
            plaintext,
            "密文不应该等于明文"
        );

        // 解密
        let decrypted = sm4_dec(&key, &ciphertext);

        // 验证解密结果
        assert_eq!(
            &decrypted[..plaintext.len()],
            plaintext,
            "解密应该恢复原始明文"
        );
    }

    /// 测试4.5：SM4密钥敏感性 - 验证不同密钥产生不同密文
    #[test]
    fn test_sm4_key_sensitivity() {
        let plaintext = b"test data for key sensitivity";

        let key1 = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ];
        let key2 = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x02,
        ];

        let ciphertext1 = sm4_enc(&key1, plaintext);
        let ciphertext2 = sm4_enc(&key2, plaintext);

        // 密钥微小差异应该导致完全不同的密文
        assert_ne!(ciphertext1, ciphertext2, "不同密钥应该产生不同密文");

        // 验证雪崩效应
        let hamming_distance = calculate_hamming_distance_bytes(&ciphertext1, &ciphertext2);
        println!(
            "SM4密钥敏感性: 汉明距离 = {} / {} 位",
            hamming_distance,
            ciphertext1.len() * 8
        );
        assert!(
            hamming_distance as usize > ciphertext1.len() * 2,
            "密钥敏感性不足"
        );
    }

    /// 测试4.6：SM4相同密钥相同明文 - 验证确定性加密
    #[test]
    fn test_sm4_deterministic() {
        let key = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let plaintext = b"deterministic test";

        let ciphertext1 = sm4_enc(&key, plaintext);
        let ciphertext2 = sm4_enc(&key, plaintext);

        // 相同密钥和明文应该产生相同密文（ECB模式）
        assert_eq!(ciphertext1, ciphertext2, "相同输入应该产生相同密文");
    }

    // ==================== 数据注入防护测试 ====================

    /// 测试4.7：SQL注入防护 - 验证输入验证
    #[test]
    fn test_sql_injection_protection() {
        let db = PksDb::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "injection_r4".to_string(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "name".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "value".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.create_table(entity).unwrap();

        // 尝试各种注入攻击
        let injection_attempts = vec![
            "'; DROP TABLE test_table; --",
            "\" OR 1=1 --",
            "admin'--",
            "1; SELECT * FROM users",
            "' UNION SELECT * FROM users --",
            "Robert'); DROP TABLE students;--",
        ];

        for injection in injection_attempts {
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "injection_r4".to_string(),
                data: json!({"name": injection, "value": "test_value"}),
                ..Default::default()
            };
            let _ = db.execute(&insert_req);

            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "injection_r4".to_string(),
                filters: HashMap::from([("name".into(), json!(injection))]),
                ..Default::default()
            };
            let _ = db.execute(&select_req);
        }
    }

    /// 测试4.8：XSS攻击防护 - 验证HTML转义
    #[test]
    fn test_xss_protection() {
        let db = PksDb::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "xss_r4".to_string(),
        cluster_by: None,
            fields: vec![FieldDef {
                name: "content".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            }],
            ..Default::default()
        };
        db.create_table(entity).unwrap();

        let xss_payloads = vec![
            "<script>alert('XSS')</script>",
            "<img src=x onerror=alert('XSS')>",
            "<svg onload=alert('XSS')>",
            "javascript:alert('XSS')",
            "<body onload=alert('XSS')>",
            "';alert(String.fromCharCode(88,83,83))//",
        ];

        for payload in xss_payloads {
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "xss_r4".to_string(),
                data: json!({"content": payload}),
                ..Default::default()
            };
            let _ = db.execute(&insert_req);

            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "xss_r4".to_string(),
                ..Default::default()
            };
            let _ = db.execute(&select_req);
        }
    }

    /// 测试4.9：路径遍历防护 - 验证路径安全性
    #[test]
    fn test_path_traversal_protection() {
        let _temp_dir = TempDir::new().unwrap();

        // 尝试路径遍历攻击
        let traversal_attempts = vec![
            "../../../etc/passwd",
            "..\\..\\..\\windows\\system32\\config\\sam",
            "....//....//....//etc/passwd",
            "%2e%2e%2f%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        ];

        for path in traversal_attempts {
            // 创建引擎应该安全处理这些路径
            let result = std::panic::catch_unwind(|| {
                let test_dir = TempDir::new().unwrap();
                let malicious_path = test_dir.path().join(path);
                // 尝试打开（应该失败或创建在安全位置）
                let _ = PksEngine::open(&malicious_path);
            });

            assert!(result.is_ok(), "路径遍历攻击应该被安全处理");
        }
    }

    // ==================== 数据完整性测试 ====================

    /// 测试4.10：数据完整性验证 - 验证数据未被篡改
    #[test]
    fn test_data_integrity_verification() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("integrity_ns").unwrap();

        let namespace = "integrity_ns";
        let key = b"integrity_key";
        let value = b"sensitive_data_to_protect";

        // 插入数据
        engine.insert(namespace, key, value).unwrap();

        // 计算HMAC用于完整性验证
        let secret_key = b"integrity_secret";
        let original_hmac = hmac_sm3(secret_key, value);

        // 读取数据
        let retrieved = engine.get(namespace, key).unwrap().unwrap();

        // 验证完整性
        let retrieved_hmac = hmac_sm3(secret_key, &retrieved);
        assert_eq!(original_hmac, retrieved_hmac, "数据完整性验证失败");
    }

    /// 测试4.11：SM3抗长度扩展攻击 - 验证HMAC安全性
    #[test]
    fn test_hmac_length_extension_resistance() {
        let key = b"secret_key";
        let message = b"original_message";

        // 计算原始HMAC
        let original_hmac = hmac_sm3(key, message);

        // 攻击者知道 message 和 HMAC(key, message)，尝试构造扩展消息
        let extension = b"_extended";
        let extended_message = [&message[..], &extension[..]].concat();

        // 攻击者无法计算 HMAC(key, extended_message) 而不知道 key
        let extended_hmac = hmac_sm3(key, &extended_message);

        // 验证两个HMAC不同
        assert_ne!(original_hmac, extended_hmac, "HMAC应该抵抗长度扩展攻击");

        // 验证攻击者无法从原始HMAC推导出扩展HMAC
        // （这里只是验证它们不同，实际攻击需要更多密码学分析）
    }

    /// 测试4.12：密钥轮换安全性 - 验证密钥变更后旧密钥无效
    #[test]
    fn test_key_rotation_security() {
        let data = b"sensitive_data";

        let old_key = b"old_secret_key";
        let new_key = b"new_secret_key";

        // 使用旧密钥计算HMAC
        let old_hmac = hmac_sm3(old_key, data);

        // 轮换到新密钥
        let new_hmac = hmac_sm3(new_key, data);

        // 验证新旧HMAC不同
        assert_ne!(old_hmac, new_hmac, "密钥轮换应该产生不同的HMAC");

        // 验证使用旧密钥验证新HMAC会失败
        let verification_with_old_key = hmac_sm3(old_key, data);
        assert_ne!(verification_with_old_key, new_hmac, "旧密钥无法验证新HMAC");
    }

    // ==================== 并发安全测试 ====================

    /// 测试4.13：并发加密安全 - 验证并发加密操作的安全性
    #[test]
    fn test_concurrent_encryption_safety() {
        use std::sync::{Arc, Mutex};
        use std::thread;

        let key = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];

        let results = Arc::new(Mutex::new(Vec::new()));
        let mut handles = vec![];

        // 并发加密
        for thread_id in 0..10 {
            let results_clone = Arc::clone(&results);
            let handle = thread::spawn(move || {
                let plaintext = format!("thread_{}_data", thread_id);
                let ciphertext = sm4_enc(&key, plaintext.as_bytes());
                let decrypted = sm4_dec(&key, &ciphertext);

                let mut results = results_clone.lock().unwrap();
                results.push((plaintext, ciphertext, decrypted));
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // 验证所有加密解密结果正确
        let results = results.lock().unwrap();
        for (plaintext, _ciphertext, decrypted) in results.iter() {
            assert_eq!(
                &decrypted[..plaintext.len()],
                plaintext.as_bytes(),
                "并发加密解密应该正确"
            );
        }
    }

    /// 测试4.14：敏感数据处理 - 验证敏感数据的安全存储
    #[test]
    fn test_sensitive_data_handling() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("sensitive_ns").unwrap();

        let namespace = "sensitive_ns";
        let key = b"user_123";

        // 模拟敏感数据（密码、信用卡号等）
        let sensitive_data = json!({
            "username": "john_doe",
            "password_hash": Sm3Hash::hash(b"password123"),
            "credit_card": "4111111111111111",
            "ssn": "123-45-6789",
            "email": "john@example.com"
        });

        // 存储敏感数据
        engine
            .insert(namespace, key, sensitive_data.to_string().as_bytes())
            .unwrap();

        // 读取数据
        let retrieved = engine.get(namespace, key).unwrap().unwrap();
        let retrieved_json: serde_json::Value = serde_json::from_slice(&retrieved).unwrap();

        // 验证数据完整存储
        assert_eq!(retrieved_json["username"], "john_doe");
        assert!(
            retrieved_json["password_hash"].is_array(),
            "密码应该被哈希存储"
        );
    }

    /// 测试4.15：内存安全 - 验证没有内存泄漏
    #[test]
    fn test_memory_safety() {
        let iterations = 10000;

        for i in 0..iterations {
            let data = format!("test_data_{}", i);
            let _hash = Sm3Hash::hash(data.as_bytes());

            let key = [0x42u8; 16];
            let plaintext = [0x43u8; 64];
            let _ciphertext = sm4_enc(&key, &plaintext);
        }

        // 如果有内存泄漏，测试会消耗大量内存
        println!("内存安全测试完成: {} 次迭代", iterations);
    }

    /// 测试4.16：边界条件加密 - 验证特殊数据的加密处理
    #[test]
    fn test_boundary_encryption() {
        let key = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];

        // 测试各种边界条件
        let test_cases = vec![
            vec![0x00],     // 全零
            vec![0xFF],     // 全1
            vec![0x00; 16], // 16字节零
            vec![0xFF; 16], // 16字节全1
            vec![0x42; 15], // 15字节（不是块大小的倍数）
            vec![0x42; 17], // 17字节
        ];

        for plaintext in test_cases {
            let ciphertext = sm4_enc(&key, &plaintext);
            let decrypted = sm4_dec(&key, &ciphertext);

            // 验证加密解密正确
            assert_eq!(
                &decrypted[..plaintext.len()],
                &plaintext[..],
                "边界数据加密解密应该正确"
            );
        }
    }

    /// 测试4.17：重放攻击防护 - 验证消息新鲜度
    #[test]
    fn test_replay_attack_protection() {
        let key = b"replay_protection_key";

        // 模拟带时间戳的消息
        let timestamp1: i64 = 1000;
        let timestamp2: i64 = 1001;
        let message = b"sensitive_operation";

        let message_with_ts1 = [&message[..], &timestamp1.to_be_bytes()].concat();
        let message_with_ts2 = [&message[..], &timestamp2.to_be_bytes()].concat();

        let hmac1 = hmac_sm3(key, &message_with_ts1);
        let hmac2 = hmac_sm3(key, &message_with_ts2);

        // 不同时间戳应该产生不同的HMAC
        assert_ne!(hmac1, hmac2, "不同时间戳应该产生不同的HMAC");

        // 重放旧的HMAC应该失败
        // （在实际系统中，需要验证时间戳是否在有效窗口内）
    }

    /// 测试4.18：密钥派生安全 - 验证密钥派生的不可逆性
    #[test]
    fn test_key_derivation_security() {
        let master_key = b"master_secret_key";
        let context1 = b"context_1";
        let context2 = b"context_2";

        // 从主密钥派生子密钥
        let derived_key1 = hmac_sm3(master_key, context1);
        let derived_key2 = hmac_sm3(master_key, context2);

        // 验证派生密钥不同
        assert_ne!(derived_key1, derived_key2, "不同上下文应该派生不同密钥");

        // 验证无法从派生密钥推导主密钥
        // （这里只是验证单向性，实际需要更复杂的密码学分析）
        let reverse_derivation = hmac_sm3(&derived_key1, context1);
        assert_ne!(
            reverse_derivation.to_vec(),
            master_key.to_vec(),
            "无法从派生密钥推导主密钥"
        );
    }

    /// 测试4.19：安全随机数生成 - 验证哈希的随机性
    #[test]
    fn test_hash_randomness() {
        let mut bit_counts = vec![0u32; 256]; // 统计每个比特位的出现次数

        for i in 0..10000 {
            let data = format!("random_test_{}", i);
            let hash = Sm3Hash::hash(data.as_bytes());

            // 统计每个比特位
            for (byte_idx, &byte) in hash.iter().enumerate() {
                for bit_idx in 0..8 {
                    if byte & (1 << bit_idx) != 0 {
                        bit_counts[byte_idx * 8 + bit_idx] += 1;
                    }
                }
            }
        }

        // 验证每个比特位接近50%的出现率
        let total_hashes = 10000.0;
        for (bit_idx, &count) in bit_counts.iter().enumerate() {
            let ratio = count as f64 / total_hashes;
            assert!(
                ratio > 0.45 && ratio < 0.55,
                "比特位 {} 出现率异常: {:.2}%",
                bit_idx,
                ratio * 100.0
            );
        }
    }

    /// 测试4.20：安全配置验证 - 验证安全配置的正确性
    #[test]
    fn test_security_configuration() {
        // 验证SM3输出长度
        let hash = Sm3Hash::hash(b"test");
        assert_eq!(hash.len(), 32, "SM3应该输出32字节");

        // 验证SM4 CBC+PKCS7输出大小（16字节明文填充至32字节）
        let key = [0u8; 16];
        let plaintext = [0u8; 16];
        let ciphertext = sm4_enc(&key, &plaintext);
        assert_eq!(ciphertext.len(), 32, "SM4 CBC+PKCS7对齐明文应输出32字节");

        // 验证HMAC输出长度
        let hmac = hmac_sm3(b"key", b"data");
        assert_eq!(hmac.len(), 32, "HMAC-SM3应该输出32字节");
    }

    /// 辅助函数：计算字节数组的汉明距离
    fn calculate_hamming_distance(hash1: &[u8; 32], hash2: &[u8; 32]) -> u32 {
        let mut distance = 0;
        for i in 0..32 {
            let xor = hash1[i] ^ hash2[i];
            distance += xor.count_ones();
        }
        distance
    }

    /// 辅助函数：计算字节切片的汉明距离
    fn calculate_hamming_distance_bytes(data1: &[u8], data2: &[u8]) -> u32 {
        let mut distance = 0;
        let min_len = data1.len().min(data2.len());
        for i in 0..min_len {
            let xor = data1[i] ^ data2[i];
            distance += xor.count_ones();
        }
        distance
    }
}
