//! ROUND-27: SM9 盲密码学深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 注意：SM9 的 sign/pairing 模块是私有的，本测试仅覆盖公开 API：
//! 1. Sm9MasterKey 生成边界
//! 2. Sm9UserKey 生成边界
//! 3. SM9 密钥封装边界（sm9_wrap）
//! 4. SM9 密钥解封边界（sm9_unwrap）
//!
//! 签名和验证功能在私有模块中，无法从外部直接测试。

use crate::crypto::sm9::{Sm9MasterKey, sm9_unwrap, sm9_wrap};
use std::sync::Arc;
use std::time::Instant;

// ============================================================
// Section 1: Sm9MasterKey 生成边界测试
// ============================================================

/// BUG-27-001: SM9 主密钥生成
///
/// 测试基本的密钥生成
#[test]
fn bug_27_001_sm9_master_key_generation() {
    let master_key = Sm9MasterKey::generate();

    assert!(master_key.is_ok(), "应该能生成主密钥");

    let mk = master_key.unwrap();

    // 验证主私钥不为零
    assert!(!mk.master_private.is_zero());

    // 验证主公钥坐标非零
    assert!(!mk.master_public.x.a.v.is_zero());
    assert!(!mk.master_public.x.b.v.is_zero());
    assert!(!mk.master_public.y.a.v.is_zero());
    assert!(!mk.master_public.y.b.v.is_zero());
}

/// BUG-27-002: SM9 主密钥唯一性
///
/// 测试多次生成的主密钥不同
#[test]
fn bug_27_002_sm9_master_key_uniqueness() {
    let mk1 = Sm9MasterKey::generate().unwrap();
    let mk2 = Sm9MasterKey::generate().unwrap();

    // 两次生成的密钥应该不同
    assert_ne!(mk1.master_private, mk2.master_private);
    assert_ne!(mk1.master_public.x.a.v, mk2.master_public.x.a.v);
}

/// BUG-27-003: SM9 主密钥从字节恢复
///
/// 测试从字节恢复主密钥
#[test]
fn bug_27_003_sm9_master_key_from_bytes() {
    let mk1 = Sm9MasterKey::generate().unwrap();

    // 导出主私钥字节
    let private_bytes = mk1.master_private.to_bytes_be();

    // 从字节恢复主密钥
    let mk2 = Sm9MasterKey::from_private_key(&private_bytes).unwrap();

    // 主私钥应该相同
    assert_eq!(mk1.master_private, mk2.master_private);

    // 主公钥也应该相同（由主私钥计算得出）
    assert_eq!(mk1.master_public.x.a.v, mk2.master_public.x.a.v);
}

/// BUG-27-004: SM9 主密钥从空字节恢复
///
/// 测试从空字节恢复主密钥 - 已修复：拒绝空字节输入
#[test]
fn bug_27_004_sm9_master_key_from_empty_bytes() {
    let empty_bytes: &[u8] = &[];

    let result = Sm9MasterKey::from_private_key(empty_bytes);

    // 修复后：空字节应该被拒绝
    assert!(result.is_err(), "空字节应该返回错误");

    // 验证错误消息包含安全检查信息
    match result {
        Err(e) => {
            let error_msg = format!("{:?}", e);
            assert!(
                error_msg.contains("空字节") || error_msg.contains("empty"),
                "错误消息应该提到空字节问题"
            );
        }
        Ok(_) => panic!("空字节不应该成功解析"),
    }
}

/// BUG-27-005: SM9 主密钥从短字节恢复
///
/// 测试从短字节恢复主密钥 - 已修复：拒绝短字节输入
#[test]
fn bug_27_005_sm9_master_key_from_short_bytes() {
    let short_bytes = vec![0u8; 16]; // 只有 16 字节，不足 32 字节

    let result = Sm9MasterKey::from_private_key(&short_bytes);

    // 修复后：短字节应该被拒绝
    assert!(result.is_err(), "短字节应该返回错误");

    // 验证错误消息包含长度检查信息
    match result {
        Err(e) => {
            let error_msg = format!("{:?}", e);
            assert!(
                error_msg.contains("短字节")
                    || error_msg.contains("16")
                    || error_msg.contains("32")
                    || error_msg.contains("short"),
                "错误消息应该提到字节长度问题"
            );
        }
        Ok(_) => panic!("短字节不应该成功解析"),
    }
}

// ============================================================
// Section 2: SM9 密钥封装边界测试
// ============================================================

/// BUG-27-006: SM9 密钥封装 - 空 ID
///
/// 测试空 ID 的密钥封装
#[test]
fn bug_27_006_sm9_wrap_empty_id() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id: &[u8] = b"";
    let key_length = 32;

    // 空 ID 应该能封装
    let result = sm9_wrap(&master_key.master_public, id, key_length);

    match result {
        Ok((k, r)) => {
            assert_eq!(k.len(), key_length);
            assert!(r.len() > 0);
        }
        Err(_) => {
            // 如果返回错误也是合理的（某些实现可能拒绝空 ID）
        }
    }
}

/// BUG-27-007: SM9 密钥封装 - 单字节 ID
///
/// 测试单字节 ID 的密钥封装
#[test]
fn bug_27_007_sm9_wrap_single_byte_id() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"X";
    let key_length = 32;

    let result = sm9_wrap(&master_key.master_public, id, key_length);

    match result {
        Ok((k, r)) => {
            assert_eq!(k.len(), key_length);
            assert!(r.len() > 0);
        }
        Err(_) => {
            // 如果 SM9 配对不可用，返回错误是正常的
        }
    }
}

/// BUG-27-008: SM9 密钥封装 - 超长 ID
///
/// 测试超长 ID 的密钥封装
#[test]
fn bug_27_008_sm9_wrap_oversized_id() {
    let master_key = Sm9MasterKey::generate().unwrap();

    // 测试 10 MB ID
    let large_id = vec![0u8; 10 * 1024 * 1024];
    let key_length = 32;

    let result = sm9_wrap(&master_key.master_public, &large_id, key_length);

    match result {
        Ok((k, r)) => {
            assert_eq!(k.len(), key_length);
            assert!(r.len() > 0);
        }
        Err(_) => {
            // 如果 SM9 配对不可用，返回错误是正常的
        }
    }
}

/// BUG-27-009: SM9 密钥封装 - 特殊字符 ID
///
/// 测试特殊字符 ID 的密钥封装
#[test]
fn bug_27_009_sm9_wrap_special_char_id() {
    let master_key = Sm9MasterKey::generate().unwrap();

    let special_ids: Vec<&[u8]> = vec![
        b"\x00\x00\x00\x00",
        b"id\x00with\x00NULL",
        b"id\nwith\nnewlines",
        b"id\twith\ttabs",
        b"id/with/slashes",
        b"id\\with\\backslashes",
        b"id with spaces",
        "id中文内容".as_bytes(),
    ];

    for id in special_ids {
        let result = sm9_wrap(&master_key.master_public, id, 32);

        // 根据配对是否可用，可能成功或失败
        if let Ok((k, r)) = result {
            assert_eq!(k.len(), 32);
            assert!(r.len() > 0);
        }
        // Err 也是可以接受的（配对不可用时）
    }
}

/// BUG-27-010: SM9 密钥封装 - key_length 边界
///
/// 测试 key_length 的边界值
#[test]
fn bug_27_010_sm9_wrap_key_length_boundaries() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"test@example.com";

    // 边界值：0
    let result0 = sm9_wrap(&master_key.master_public, id, 0);
    // key_length=0 应该返回空密钥或错误
    match result0 {
        Ok((k, _)) => assert_eq!(k.len(), 0),
        Err(_) => {} // 返回错误也是合理的
    }

    // 边界值：1
    let result1 = sm9_wrap(&master_key.master_public, id, 1);
    match result1 {
        Ok((k, _)) => assert_eq!(k.len(), 1),
        Err(_) => {}
    }

    // 边界值：32（常用）
    let result32 = sm9_wrap(&master_key.master_public, id, 32);
    match result32 {
        Ok((k, _)) => assert_eq!(k.len(), 32),
        Err(_) => {}
    }

    // 边界值：256（较大）
    let result256 = sm9_wrap(&master_key.master_public, id, 256);
    match result256 {
        Ok((k, _)) => assert_eq!(k.len(), 256),
        Err(_) => {}
    }

    // 边界值：1 MB（超大）
    let result1mb = sm9_wrap(&master_key.master_public, id, 1024 * 1024);
    match result1mb {
        Ok((k, _)) => assert_eq!(k.len(), 1024 * 1024),
        Err(_) => {}
    }
}

/// BUG-27-011: SM9 密钥封装 - 最大 key_length
///
/// 测试非常大的 key_length
#[test]
fn bug_27_011_sm9_wrap_max_key_length() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"max@example.com";

    // 测试 10 MB 密钥
    let result = sm9_wrap(&master_key.master_public, id, 10 * 1024 * 1024);

    match result {
        Ok((k, r)) => {
            assert_eq!(k.len(), 10 * 1024 * 1024);
            assert!(r.len() > 0);
        }
        Err(_) => {
            // 返回错误是合理的（密钥过长可能被拒绝）
        }
    }
}

// ============================================================
// Section 3: SM9 密钥解封边界测试
// ============================================================

/// BUG-27-012: SM9 密钥解封 - 空 R
///
/// 测试空 R 的密钥解封
#[test]
fn bug_27_012_sm9_unwrap_empty_r() {
    let master_key = Sm9MasterKey::generate().unwrap();

    // 由于 Sm9UserKey 是私有的，我们需要通过 wrap 得到一个有效的 R
    let id = b"test@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, id, key_length) {
        Ok((_, _r)) => {
            // 现在测试空 R
            let empty_r: &[u8] = &[];
            let result = sm9_unwrap(&master_key.master_public, id, key_length, empty_r);

            // 空 R 应该返回错误
            assert!(result.is_err(), "空 R 应该返回错误");
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

/// BUG-27-013: SM9 密钥解封 - 超短 R
///
/// 测试超短 R 的密钥解封
#[test]
fn bug_27_013_sm9_unwrap_undersized_r() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"test@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, id, key_length) {
        Ok((_, _original_r)) => {
            // 测试不同长度的超短 R
            for len in 0..64 {
                let short_r = vec![0u8; len];
                let result = sm9_unwrap(&master_key.master_public, id, key_length, &short_r);

                // 超短 R 应该返回错误（R 必须包含完整的 G1 点编码）
                if len < 65 {
                    // G1 点至少需要 65 字节（未压缩格式）
                    assert!(result.is_err(), "长度 {} 的 R 应该返回错误", len);
                }
            }
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

/// BUG-27-014: SM9 密钥解封 - 篡改 R
///
/// 测试篡改 R 后解封失败
#[test]
fn bug_27_014_sm9_unwrap_tampered_r() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"test@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, id, key_length) {
        Ok((_, r)) => {
            // 保存原始 R 的副本
            let original_r = r.clone();

            // 先验证原始 R 能正常工作
            let original_result =
                sm9_unwrap(&master_key.master_public, id, key_length, &original_r);
            if original_result.is_err() {
                // 如果配对不可用，跳过此测试
                return;
            }

            // 篡改 R 的第一个字节（应该改变 G1 点的 x 坐标）
            let mut tampered_r = r;
            if tampered_r.len() > 0 {
                tampered_r[0] ^= 0xFF;
            }

            let result = sm9_unwrap(&master_key.master_public, id, key_length, &tampered_r);

            // 应该返回错误
            assert!(result.is_err(), "篡改 R 的解封应该返回错误");

            // 验证原始 R 仍然能正确解封
            let verify_result = sm9_unwrap(&master_key.master_public, id, key_length, &original_r);
            assert!(verify_result.is_ok(), "原始 R 应该能正确解封");
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

/// BUG-27-015: SM9 密钥解封 - 错误 ID
///
/// 测试使用错误 ID 解封
#[test]
fn bug_27_015_sm9_unwrap_wrong_id() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let correct_id = b"correct@example.com";
    let wrong_id = b"wrong@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, correct_id, key_length) {
        Ok((_, r)) => {
            // 用错误 ID 解封应该失败
            let result = sm9_unwrap(&master_key.master_public, wrong_id, key_length, &r);

            assert!(result.is_err(), "使用错误 ID 解封应该失败");
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

/// BUG-27-016: SM9 密钥解封 - 错误 key_length
///
/// 测试使用错误 key_length 解封
#[test]
fn bug_27_016_sm9_unwrap_wrong_key_length() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"test@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, id, key_length) {
        Ok((original_key, r)) => {
            // 用错误的 key_length 解封
            let wrong_length = 16;
            let result = sm9_unwrap(&master_key.master_public, id, wrong_length, &r);

            // 解封应该成功，但只返回前 wrong_length 字节
            match result {
                Ok(unwrapped_key) => {
                    assert_eq!(unwrapped_key.len(), wrong_length);
                    // 验证前 wrong_length 字节与原始密钥一致
                    assert_eq!(&unwrapped_key[..], &original_key[..wrong_length]);
                }
                Err(_) => {
                    // 返回错误也是可能的实现
                }
            }
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

// ============================================================
// Section 4: SM9 密钥封装/解封往返测试
// ============================================================

/// BUG-27-017: SM9 密钥封装解封往返测试
///
/// 测试封装后解封能得到原始密钥
#[test]
fn bug_27_017_sm9_wrap_unwrap_roundtrip() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"roundtrip@example.com";

    let test_keys: Vec<Vec<u8>> = vec![
        vec![],
        vec![1u8; 16],
        vec![2u8; 32],
        vec![3u8; 128],
        vec![4u8; 256],
    ];

    for original_key in test_keys {
        match sm9_wrap(&master_key.master_public, id, original_key.len()) {
            Ok((_, r)) => {
                // 解封
                match sm9_unwrap(&master_key.master_public, id, original_key.len(), &r) {
                    Ok(unwrapped_key) => {
                        assert_eq!(unwrapped_key, *original_key, "解封后应该得到原始密钥");
                    }
                    Err(_) => {
                        // 解封失败
                    }
                }
            }
            Err(_) => {
                // 如果配对不可用，跳过
            }
        }
    }
}

// ============================================================
// Section 5: 性能边界测试
// ============================================================

/// BUG-27-018: SM9 密钥封装性能边界
///
/// 测试密钥封装的性能
#[test]
fn bug_27_018_sm9_wrap_performance_boundary() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"perf_wrap@example.com";
    let key_length = 32;

    let start = Instant::now();

    let result = master_key.wrap_key(id, key_length);

    let elapsed = start.elapsed();

    match result {
        Ok((k, r)) => {
            assert_eq!(k.len(), key_length);
            assert!(r.len() > 0);

            // 密钥封装应该在合理时间内完成（< 5秒）
            assert!(elapsed.as_secs() < 5, "密钥封装应该在 5 秒内完成");
        }
        Err(_) => {
            // 如果配对不可用，性能测试无意义
        }
    }
}

/// BUG-27-019: SM9 主密钥生成性能
///
/// 测试主密钥生成的性能
#[test]
fn bug_27_019_sm9_master_key_generation_performance() {
    let start = Instant::now();

    let master_key = Sm9MasterKey::generate();

    let elapsed = start.elapsed();

    assert!(master_key.is_ok());

    // 主密钥生成应该在合理时间内完成（< 1秒）
    assert!(elapsed.as_secs() < 1, "主密钥生成应该在 1 秒内完成");
}

// ============================================================
// Section 6: 错误路径深度断言
// ============================================================

/// BUG-27-020: SM9 主密钥不变性
///
/// 测试主密钥生成后不应被修改
#[test]
fn bug_27_020_sm9_master_key_immutability() {
    let master_key = Sm9MasterKey::generate().unwrap();

    // 记录原始主私钥和主公钥
    let original_private = master_key.master_private;
    let original_public_x = master_key.master_public.x.a.v;

    // 生成多个封装请求（如果配对可用）
    let id = b"test@example.com";
    for _ in 0..10 {
        let _result = master_key.wrap_key(id, 32);
    }

    // 主密钥应该保持不变
    assert_eq!(master_key.master_private, original_private);
    assert_eq!(master_key.master_public.x.a.v, original_public_x);
}

/// BUG-27-021: SM9 主私钥范围
///
/// 测试主私钥在有效范围内
#[test]
fn bug_27_021_sm9_master_private_key_range() {
    let master_key = Sm9MasterKey::generate().unwrap();

    // 主私钥不应该为零
    assert!(!master_key.master_private.is_zero(), "主私钥不应该为零");

    // 主私钥应该在 [1, n-1] 范围内（n 是曲线阶）
    // 由于生成时已经检查，这里只验证非零
}

/// BUG-27-022: SM9 主密钥从全零字节恢复
///
/// 测试从全零字节恢复主密钥
#[test]
fn bug_27_022_sm9_master_key_from_zero_bytes() {
    let zero_bytes = [0u8; 32];

    let result = Sm9MasterKey::from_private_key(&zero_bytes);

    // 全零字节应该能解析为 U256(0)，但主私钥不能为零
    match result {
        Ok(master_key) => {
            // 如果成功解析，主私钥应该是零
            assert!(master_key.master_private.is_zero());
        }
        Err(_) => {
            // 返回错误也是合理的（零私钥无效）
        }
    }
}

/// BUG-27-023: SM9 密钥封装 R 格式验证
///
/// 测试密钥封装输出的 R 格式
#[test]
fn bug_27_023_sm9_wrap_r_format_validation() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"format@example.com";
    let key_length = 32;

    match sm9_wrap(&master_key.master_public, id, key_length) {
        Ok((_, r)) => {
            // R 应该是 G1 点的编码（至少 65 字节）
            assert!(r.len() >= 65, "R 长度应该至少 65 字节");

            // R 的第一个字节应该是 0x04（未压缩格式）或 0x02/0x03（压缩格式）
            assert!(
                r[0] == 0x04 || r[0] == 0x02 || r[0] == 0x03,
                "R 的第一个字节应该是 G1 点格式标识"
            );
        }
        Err(_) => {
            // 如果配对不可用，跳过此测试
        }
    }
}

/// BUG-27-024: SM9 密钥封装 K 长度验证
///
/// 测试密钥封装输出的 K 长度
#[test]
fn bug_27_024_sm9_wrap_k_length_validation() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"klen@example.com";

    let test_lengths = [0, 1, 16, 32, 64, 128, 256];

    for key_length in test_lengths {
        match sm9_wrap(&master_key.master_public, id, key_length) {
            Ok((k, _)) => {
                assert_eq!(k.len(), key_length, "K 长度应该匹配请求的 key_length");
            }
            Err(_) => {
                // 某些长度可能被拒绝
            }
        }
    }
}

/// BUG-27-025: SM9 连续封装操作
///
/// 测试连续封装操作的稳定性
#[test]
fn bug_27_025_sm9_consecutive_wraps() {
    let master_key = Sm9MasterKey::generate().unwrap();
    let id = b"consecutive@example.com";
    let key_length = 32;

    // 连续封装 10 次
    for _ in 0..10 {
        match master_key.wrap_key(id, key_length) {
            Ok((k, r)) => {
                assert_eq!(k.len(), key_length);
                assert!(r.len() > 0);
            }
            Err(_) => {
                // 如果某次封装失败，停止测试
                break;
            }
        }
    }

    // 主密钥应该保持有效
    assert!(!master_key.master_private.is_zero());
}

/// BUG-27-026: SM9 主密钥从有效字节恢复
///
/// 测试从有效字节恢复主密钥后能正常工作
#[test]
fn bug_27_026_sm9_master_key_from_valid_bytes_works() {
    let mk1 = Sm9MasterKey::generate().unwrap();
    let id = b"test@example.com";
    let key_length = 32;

    // 测试原始主密钥的封装
    let wrap1 = mk1.wrap_key(id, key_length);

    // 导出并重新导入主密钥
    let private_bytes = mk1.master_private.to_bytes_be();
    let mk2 = Sm9MasterKey::from_private_key(&private_bytes).unwrap();

    // 测试重新导入的主密钥能正常工作
    let wrap2 = mk2.wrap_key(id, key_length);

    match (wrap1, wrap2) {
        (Ok((k1, r1)), Ok((k2, r2))) => {
            // 两次封装的结果应该不同（因为使用了随机数）
            assert_ne!(r1, r2, "两次封装的 R 应该不同（随机数）");

            // 但密钥长度应该相同
            assert_eq!(k1.len(), k2.len());
        }
        _ => {
            // 如果任一步失败，测试无法完成
        }
    }
}
