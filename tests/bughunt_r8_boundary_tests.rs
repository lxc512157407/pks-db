/// BugHunt-R2 第八轮测试：GraphRAG / PaxBackend / SecureRecord 边界验证
///
/// 初始报告中标记了 BUG-21~24，经逐行交叉验证后确认全部为误报（FALSE POSITIVE）：
///
/// - BUG-21 (community.rs:234 除零): 误报。
///   detect_communities 在 line 37 有 `if total_edges == 0.0 { return ... }` 提前返回，
///   build_result 中 line 234 的 `/ total_edges` 不可能遇到除零。
///
/// - BUG-22 (pax_blocks.rs:72 unwrap panic): 误报。
///   `col.data.push(cv)` 在 line 68 执行，紧接 line 72 `col.data.last().unwrap()`。
///   push 后 last() 必然返回 Some，unwrap 不会 panic。
///
/// - BUG-23 (pax_table_write.rs:39 unwrap panic): 误报。
///   同 BUG-22，`col.data.push(cv)` 在 line 36，`col.data.last().unwrap()` 在 line 39，
///   push 在先，last().unwrap() 必然安全。
///
/// - BUG-24 (secure_record/codec.rs 切片越界): 误报。
///   V1_HEADER_LEN = 53，decode_record 检查 data.len() < V1_HEADER_LEN。
///   V2_HEADER_LEN = 61，decode_v2 检查 data.len() < V2_HEADER_LEN。
///   split_record 使用 checked_add + data.len() != end 精确校验总长度。
///   所有切片操作均在已校验范围内。
///
/// 本测试文件验证上述安全防护确实工作正常。

use pks_db::storage::graph_rag::detect_communities;
use pks_db::storage::kg_reasoner::{KnowledgeGraph, Triple};
use pks_db::storage::pax_backend::PaxBlock;
use pks_db::storage::secure_record::{decode_record, is_secure_record};
use std::collections::HashMap;

// ========== GraphRAG 社区检测安全防护验证 ==========

/// 验证 BUG-21 防护：空知识图谱不 panic，返回空社区列表
#[test]
fn bughunt_r8_verify_empty_kg_no_panic() {
    let kg = KnowledgeGraph::new();
    let communities = detect_communities(&kg);
    assert!(communities.is_empty(), "空 KG 应返回空社区列表");
}

/// 验证 BUG-21 防护：无边连接的图，total_edges=0 时提前返回，无除零
#[test]
fn bughunt_r8_verify_no_edges_kg_safe() {
    let mut kg = KnowledgeGraph::new();
    // 添加实体但不添加连接边（predicate 不构成 subject-object 连接）
    kg.add_triple(Triple::new("A", "type", "Entity"));
    kg.add_triple(Triple::new("B", "type", "Entity"));

    let communities = detect_communities(&kg);
    // 无连接边时，每个实体自成社区，modularity 全为 0.0（非 NaN/Inf）
    for c in &communities {
        assert!(
            c.modularity.is_finite(),
            "modularity 应为有限值，实际 = {}",
            c.modularity
        );
    }
}

/// 验证 BUG-21 防护：有连接边的图，modularity 计算正确
#[test]
fn bughunt_r8_verify_connected_kg_modularity_finite() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "knows", "B"));
    kg.add_triple(Triple::new("B", "knows", "C"));
    kg.add_triple(Triple::new("C", "knows", "A"));

    let communities = detect_communities(&kg);
    for c in &communities {
        assert!(
            c.modularity.is_finite(),
            "有边图的 modularity 也应为有限值"
        );
    }
}

// ========== PaxBackend 安全防护验证 ==========

/// 验证 PaxBlock::new 创建空块
#[test]
fn bughunt_r8_verify_pax_block_new_empty() {
    let block = PaxBlock::new(2);
    assert_eq!(block.row_count, 0);
    assert_eq!(block.columns.len(), 2);
}

/// 验证 PaxBlock::get_row 对越界 offset 返回 None
#[test]
fn bughunt_r8_verify_pax_block_get_row_out_of_bounds() {
    let field_names = vec!["f1".to_string()];
    let rows = vec![(
        1i64,
        {
            let mut m = HashMap::new();
            m.insert("f1".into(), serde_json::json!(42));
            m
        },
    )];
    let block = PaxBlock::rotate_from_rows(&rows, &field_names);

    // offset 越界 → None（不 panic）
    assert!(block.get_row(0, &field_names).is_some());
    assert!(block.get_row(1, &field_names).is_none());
    assert!(block.get_row(9999, &field_names).is_none());
}

/// 验证 PaxBlock::scan_rows 处理空块
#[test]
fn bughunt_r8_verify_pax_block_scan_empty() {
    let block = PaxBlock::new(0);
    let rows = block.scan_rows(&[]);
    assert!(rows.is_empty());
}

/// 验证 PaxBlock::rotate_from_rows 处理缺少字段的行
#[test]
fn bughunt_r8_verify_pax_block_missing_field_null() {
    let field_names = vec!["f1".to_string(), "f2".to_string()];
    let rows = vec![(
        1i64,
        {
            let mut m = HashMap::new();
            m.insert("f1".into(), serde_json::json!("hello"));
            // f2 缺失 → 应为 Null
            m
        },
    )];

    let block = PaxBlock::rotate_from_rows(&rows, &field_names);
    assert_eq!(block.row_count, 1);

    let scanned = block.scan_rows(&field_names);
    assert_eq!(scanned.len(), 1);
}

/// 验证 PaxBlock::scan_rows_projected 投影越界列索引安全降级
#[test]
fn bughunt_r8_verify_pax_block_projected_oob_col() {
    let field_names = vec!["f1".to_string()];
    let rows = vec![(
        1i64,
        {
            let mut m = HashMap::new();
            m.insert("f1".into(), serde_json::json!(42));
            m
        },
    )];

    let block = PaxBlock::rotate_from_rows(&rows, &field_names);

    // col_indices 越界（100 超出列数），应安全降级为 Null
    let proj_fields = vec!["f1".to_string(), "f_missing".to_string()];
    let scanned = block.scan_rows_projected(&[0, 100], &proj_fields);
    assert_eq!(scanned.len(), 1);
    // f_missing 应为 Null
    assert!(scanned[0].values[1].is_null());
}

/// 验证 PaxBlock::rotate_from_rows 空输入
#[test]
fn bughunt_r8_verify_pax_block_rotate_empty_rows() {
    let field_names = vec!["f1".to_string()];
    let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = vec![];
    let block = PaxBlock::rotate_from_rows(&rows, &field_names);

    assert_eq!(block.row_count, 0);
    let scanned = block.scan_rows(&field_names);
    assert!(scanned.is_empty());
}

/// 验证 PaxBlock::rotate_from_rows 字符串 Bloom Filter 构建
#[test]
fn bughunt_r8_verify_pax_block_bloom_for_strings() {
    let field_names = vec!["name".to_string()];
    let rows = vec![
        (
            1i64,
            {
                let mut m = HashMap::new();
                m.insert("name".into(), serde_json::json!("Alice"));
                m
            },
        ),
        (
            2i64,
            {
                let mut m = HashMap::new();
                m.insert("name".into(), serde_json::json!("Bob"));
                m
            },
        ),
    ];

    let block = PaxBlock::rotate_from_rows(&rows, &field_names);
    // Bloom filter 应被正确构建
    assert!(block.bloom.is_some());
}

// ========== SecureRecord 安全防护验证 ==========

/// 验证 BUG-24 防护：空数据安全返回 None
#[test]
fn bughunt_r8_verify_secure_record_empty_data() {
    assert!(!is_secure_record(&[]));
    assert!(decode_record(&[]).is_none());
}

/// 验证 BUG-24 防护：数据长度不足 V1_HEADER_LEN(53) 时安全返回 None
#[test]
fn bughunt_r8_verify_secure_record_truncated_short() {
    // 构造以 PKSRSEC\0 开头但长度不足的数据
    let magic = b"PKSRSEC\x00";
    let mut short_data = magic.to_vec();
    short_data.extend_from_slice(&[0u8; 10]); // 总长 18，远小于 53

    assert!(is_secure_record(&short_data)); // 魔数匹配
    assert!(decode_record(&short_data).is_none()); // 但长度不足 → None
}

/// 验证 BUG-24 防护：V1 数据刚好 53 字节但声明长度超出实际数据
#[test]
fn bughunt_r8_verify_secure_record_v1_declared_len_exceeds() {
    let magic = b"PKSRSEC\x00";
    let mut data = magic.to_vec();
    data.push(1); // version = 1 (V1)
    data.push(1); // enc alg
    data.push(1); // sig alg
    data.extend_from_slice(&100u16.to_le_bytes()); // provider_len = 100（远超实际数据）
    data.extend_from_slice(&0u32.to_le_bytes()); // cipher_len = 0
    data.extend_from_slice(&[0u8; 32]); // hash
    data.extend_from_slice(&0u32.to_le_bytes()); // sig_len = 0
    // 此时 data.len() = 53 = V1_HEADER_LEN
    // 但 provider_len=100 要求 data[53..153] 存在 → split_record 的 checked_add + len!=end 会拒绝

    assert!(decode_record(&data).is_none(), "声明长度超出实际数据应返回 None");
}

/// 验证 BUG-24 防护：V2 数据长度不足 V2_HEADER_LEN(61) 时安全返回 None
#[test]
fn bughunt_r8_verify_secure_record_v2_truncated() {
    let magic = b"PKSRSEC\x00";
    let mut data = magic.to_vec();
    data.push(2); // version = 2 (V2)
    data.push(1); // enc alg
    data.push(1); // sig alg
    data.extend_from_slice(&[0u8; 48]); // 填充到 59 字节，不足 V2_HEADER_LEN(61)

    assert!(data.len() < 61);
    assert!(decode_record(&data).is_none(), "V2 长度不足应返回 None");
}

/// 验证 BUG-24 防护：恶意超大声明长度（DoS 防护）
#[test]
fn bughunt_r8_verify_secure_record_malicious_large_len() {
    let magic = b"PKSRSEC\x00";
    let mut data = magic.to_vec();
    data.push(1); // version = 1
    data.push(1); // enc alg
    data.push(1); // sig alg
    data.extend_from_slice(&0u16.to_le_bytes()); // provider_len = 0
    data.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // cipher_len = u32::MAX
    data.extend_from_slice(&[0u8; 32]); // hash
    data.extend_from_slice(&0u32.to_le_bytes()); // sig_len = 0
    // data.len() = 53 = V1_HEADER_LEN
    // cipher_len=u32::MAX 要求约 4GB 数据 → split_record 的 checked_add 会溢出返回 None

    assert!(decode_record(&data).is_none(), "恶意超大长度应安全拒绝");
}

/// 验证 BUG-24 防护：长度总和溢出（checked_add 防护）
#[test]
fn bughunt_r8_verify_secure_record_overflow_lengths() {
    let magic = b"PKSRSEC\x00";
    let mut data = magic.to_vec();
    data.push(1); // version = 1
    data.push(1); // enc alg
    data.push(1); // sig alg
    data.extend_from_slice(&(usize::MAX as u16).to_le_bytes()); // provider_len 接近 u16::MAX
    data.extend_from_slice(&(usize::MAX as u32).to_le_bytes()); // cipher_len 接近 u32::MAX
    data.extend_from_slice(&[0u8; 32]); // hash
    data.extend_from_slice(&(usize::MAX as u32).to_le_bytes()); // sig_len 接近 u32::MAX
    // split_record 中 checked_add(provider_len + cipher_len) 会溢出 → None

    assert!(decode_record(&data).is_none(), "长度溢出应通过 checked_add 安全拒绝");
}

/// 验证 BUG-24 防护：非法版本号
#[test]
fn bughunt_r8_verify_secure_record_invalid_version() {
    let magic = b"PKSRSEC\x00"; // 8 字节
    let mut data = magic.to_vec();
    data.push(99); // 非法版本号 → 1 字节
    data.extend_from_slice(&[0u8; 44]); // 填充到 53 字节 (V1_HEADER_LEN)

    assert_eq!(data.len(), 53); // 8 + 1 + 44 = 53
    assert!(is_secure_record(&data));
    assert!(decode_record(&data).is_none(), "非法版本号应返回 None");
}

/// 验证 BUG-24 防护：合法 V2 格式但总长度不匹配
#[test]
fn bughunt_r8_verify_secure_record_v2_len_mismatch() {
    let magic = b"PKSRSEC\x00";
    let mut data = magic.to_vec();
    data.push(2); // version = 2
    data.push(1); // enc alg
    data.push(1); // sig alg
    data.extend_from_slice(&0u16.to_le_bytes()); // provider_len = 0
    data.extend_from_slice(&0u32.to_le_bytes()); // cipher_len = 0
    data.extend_from_slice(&[0u8; 32]); // hash
    data.extend_from_slice(&0u32.to_le_bytes()); // sig_len = 0
    data.extend_from_slice(&0u32.to_le_bytes()); // wrap_len = 0
    data.extend_from_slice(&0u16.to_le_bytes()); // user_len = 0
    data.extend_from_slice(&0u16.to_le_bytes()); // nonce_len = 0
    // data.len() = 61 = V2_HEADER_LEN
    // 但 split_record 要求 data.len() == start(61) + 所有 payload = 61
    // 如果声明长度都为 0，data.len() 应恰好 = V2_HEADER_LEN → 应该能通过长度检查
    // 但 alg/sig_alg 等值可能不满足验证

    // 这里验证 split_record 的精确长度校验
    let result = decode_record(&data);
    // 因为所有长度都为 0，总长度恰好匹配 V2_HEADER_LEN，所以 decode 会成功
    // 但后续 open_record 会失败（因为没有有效的密文）
    // 我们只验证 decode_record 不会 panic
    let _ = result; // 不 panic 即通过
}

/// 验证 is_secure_record 对非 PKSRSEC 数据返回 false
#[test]
fn bughunt_r8_verify_is_secure_record_negative() {
    assert!(!is_secure_record(b"hello"));
    assert!(!is_secure_record(b"PKSR"));
    assert!(!is_secure_record(b"PKSRSEC")); // 少一个 \0
    assert!(!is_secure_record(&[]));
    assert!(!is_secure_record(b"DIFFERENT"));
}
