//! wire_compare v11 根因复现：PaxBackend 热区水位旋转（HOT_REGION_MAX_ROWS
//! =8192）后部分 key 的 get 丢行（线上 pgwire 实锤：10000 行灌入后点查
//! 部分 key 0 行，scan 可见；in-process BitcaskBackend 无此问题——
//! 差异即 rotate 链）。
//!
//! 运行：cargo test -p pks-storage --test pax_rotate_get_loss -- --nocapture
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;

fn acc_entity() -> EntityDef {
    EntityDef {
        table_name: "acc".into(),
        fields: vec![
            FieldDef { name: "aid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn rotate_then_full_get_integrity() {
    let b = PaxBackend::new();
    b.create_table(&acc_entity()).unwrap();

    // 10 批 × 1000 行（HashMap 形态，线上 pgwire 上游同款）
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, m)
            })
            .collect();
        let refs: Vec<(i64, HashMap<String, serde_json::Value>)> = rows;
        b.insert_many_with_txn("acc", &refs, None).unwrap();
    }

    let total = b.scan("acc").unwrap().len();
    eprintln!("scan total = {total}");

    // 全 key get 体检
    let mut missing = Vec::new();
    let mut null_aid = Vec::new();
    for g in 1..=10000 {
        match b.get("acc", g).unwrap() {
            None => missing.push(g),
            Some(row) => {
                let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
                if matches!(aid, Some(CompactValue::Null)) | aid.is_none() {
                    null_aid.push(g);
                }
            }
        }
    }
    eprintln!("get missing = {} (sample {:?})", missing.len(), &missing[..missing.len().min(5)]);
    eprintln!("null-aid rows = {} (sample {:?})", null_aid.len(), &null_aid[..null_aid.len().min(5)]);
    assert!(missing.is_empty(), "rotate 后 get 丢 {} 行", missing.len());
    assert!(null_aid.is_empty(), "rotate 后 {} 行 aid 为 Null", null_aid.len());
}

#[test]
fn forced_rotate_then_full_get_integrity() {
    let b = PaxBackend::new();
    b.create_table(&acc_entity()).unwrap();
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, m)
            })
            .collect();
        b.insert_many_with_txn("acc", &rows, None).unwrap();
    }

    // 强制旋转（线上水位触发的同款函数）
    let rotated = b.rotate_hot_to_cold_force("acc").unwrap();
    eprintln!("rotated rows = {rotated}");

    let mut missing = Vec::new();
    let mut null_aid = Vec::new();
    for g in 1..=10000 {
        match b.get("acc", g).unwrap() {
            None => missing.push(g),
            Some(row) => {
                let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
                if matches!(aid, Some(CompactValue::Null)) | aid.is_none() {
                    null_aid.push(g);
                }
            }
        }
    }
    eprintln!("after rotate: missing={} null_aid={}", missing.len(), null_aid.len());
    assert!(missing.is_empty(), "强制旋转后 get 丢 {} 行: {:?}", missing.len(), &missing[..missing.len().min(8)]);
    assert!(null_aid.is_empty(), "旋转后 {} 行 aid 为 Null", null_aid.len());
}

// v11 挂账精确组合：pgwire 实链 = PaxBackend（builder 默认 engine="pax"）×
// executor 的 insert_many_binary（CompactValue 直灌）× 10 批×1000 行
// （每批 < BULK_THRESHOLD 8192 走 bitcask 热区，累计 10000 > 热区水位
// 8192 触发强制旋转）→ UPDATE 字面量 SET。
#[test]
fn pax_binary_ten_batches_then_update() {
    use pks_common::storage_backend::values_to_compact;
    let b = PaxBackend::new();
    b.create_table(&acc_entity()).unwrap();
    let field_names: Vec<String> = acc_entity().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&m, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("acc", &refs).unwrap();
    }

    let mut missing = Vec::new();
    for g in 1..=10000 {
        if b.get("acc", g).unwrap().is_none() {
            missing.push(g);
        }
    }
    eprintln!("binary 10x1000: missing={}", missing.len());
    assert!(missing.is_empty(), "缺 {} 行", missing.len());

    // UPDATE 字面量（update_many 形态）
    let mut patch = HashMap::new();
    patch.insert("abalance".to_string(), serde_json::json!(500));
    b.update_many_with_txn("acc", &[2], &patch, None).unwrap();
    match b.get("acc", 2).unwrap() {
        Some(row) => {
            let ab = row.iter().find(|(k, _)| *k == "abalance").map(|(_, v)| format!("{v:?}"));
            let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| format!("{v:?}"));
            eprintln!("after update key=2: aid={aid:?} abalance={ab:?}");
        }
        None => panic!("UPDATE 后 get(2) 丢行"),
    }
}

// v11 挂账终局：线上真实 schema = 6 列（4 用户列 + 自动附加 _pks_uid/
// _pks_owner 系统列）。此前全部复现用 4 列 entity——错位签名（aid 位
// Null）极可能源自系统列在 field_names（6）/用户灌入 values（4+2 Null）
// 与 V3 bitmap 解码（cached_field_types 6）之间的不一致。
fn acc_entity6() -> EntityDef {
    EntityDef {
        table_name: "acc6".into(),
        fields: vec![
            FieldDef { name: "aid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "_pks_uid".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "_pks_owner".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn pax_six_col_production_repro() {
    use pks_common::storage_backend::values_to_compact;
    let b = PaxBackend::new();
    b.create_table(&acc_entity6()).unwrap();
    let field_names: Vec<String> = acc_entity6().fields.iter().map(|f| f.name.clone()).collect();

    // pgwire 批量形态：用户 4 列有值，系统 2 列缺失（values_to_compact 填 Null）
    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&m, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("acc6", &refs).unwrap();
    }

    let mut missing = Vec::new();
    let mut null_aid = Vec::new();
    for g in 1..=10000 {
        match b.get("acc6", g).unwrap() {
            None => missing.push(g),
            Some(row) => {
                let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
                if matches!(aid, Some(CompactValue::Null)) | aid.is_none() {
                    null_aid.push(g);
                }
            }
        }
    }
    eprintln!("6col: missing={} null_aid={}", missing.len(), null_aid.len());
    assert!(missing.is_empty(), "缺 {} 行: {:?}", missing.len(), &missing[..missing.len().min(5)]);
    assert!(null_aid.is_empty(), "{} 行 aid Null", null_aid.len());

    // UPDATE 字面量 + 算术双触碰（线上坏行序列）
    let mut patch = HashMap::new();
    patch.insert("abalance".to_string(), serde_json::json!(500));
    b.update_many_with_txn("acc6", &[2], &patch, None).unwrap();
    let mut ops = HashMap::new();
    ops.insert("abalance".to_string(), serde_json::json!({"$sub": 700}));
    b.update_atomic_with_txn("acc6", 2, &ops, None).unwrap();
    match b.get("acc6", 2).unwrap() {
        Some(row) => {
            for (k, v) in row.iter() {
                eprintln!("col {k} = {v:?}");
            }
        }
        None => panic!("双触碰后丢行"),
    }
}

// v11.5 复现（2026-10-09 捕获完整现行）：10 批灌入 → 水位 rotate（B48 探针
// 实锤扫 9000 清 9000）→ UPDATE 已在 pax 的 key（bitcask 无行 → 只走
// table_arc.update_row 原地改块）→ storage.get 该 key 变 None（scan 可见、
// PK 等值读永久失效）。
#[test]
fn update_pax_row_breaks_pk_read() {
    use pks_common::storage_backend::values_to_compact;
    let b = PaxBackend::new();
    b.create_table(&acc_entity6()).unwrap();
    let field_names: Vec<String> = acc_entity6().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&m, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("acc6", &refs).unwrap();
    }

    // 线上时序：rotate 由第二次灌入触发的 insert 尾部水位检查驱动（9000>8192）
    // ——此处显式 force rotate 等价（bitcask 热区被清空，1-9000 只在 pax）
    let rotated = b.rotate_hot_to_cold_force("acc6").unwrap();
    eprintln!("rotated={rotated}");

    // rotate 后先验证 PK 读健康
    assert!(b.get("acc6", 6000).unwrap().is_some(), "rotate 后 get(6000) 应在");

    // UPDATE 已在 pax 的 key（bitcask 无行 → update_with_txn 只走 pax update_row）
    let mut patch = HashMap::new();
    patch.insert("abalance".to_string(), serde_json::json!(123));
    b.update_many_with_txn("acc6", &[6000], &patch, None).unwrap();

    match b.get("acc6", 6000).unwrap() {
        Some(row) => {
            let ab = row.iter().find(|(k, _)| *k == "abalance").map(|(_, v)| format!("{v:?}"));
            eprintln!("after update: abalance={ab:?}");
            assert!(ab.as_deref() == Some("I64(123)"), "UPDATE 后值错: {ab:?}");
        }
        None => panic!("复现：UPDATE 后 PK 读丢失（storage.get None）——pax update_row 原地改块破坏 key_index/读取链"),
    }
}

// v11.5 终局复现：不手动 force——完全走线上路径（第二次十批灌入的 insert
// 尾部水位检查 9000>8192 → insert_many_binary__shell 内部 rotate），
// 然后 UPDATE rotate 后已入 pax 的 key → storage.get。
#[test]
fn watermark_rotate_then_update_pk_read() {
    use pks_common::storage_backend::values_to_compact;
    let b = PaxBackend::new();
    b.create_table(&acc_entity6()).unwrap();
    let field_names: Vec<String> = acc_entity6().fields.iter().map(|f| f.name.clone()).collect();

    let inject = |b: &PaxBackend| {
        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
                .map(|g| {
                    let mut m = HashMap::new();
                    m.insert("aid".to_string(), serde_json::json!(g));
                    m.insert("bid".to_string(), serde_json::json!(1));
                    m.insert("abalance".to_string(), serde_json::json!(0));
                    m.insert("filler".to_string(), serde_json::json!(""));
                    (g, values_to_compact(&m, &field_names))
                })
                .collect();
            let refs: Vec<(i64, &[CompactValue])> =
                rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            b.insert_many_binary("acc6", &refs).unwrap();
        }
    };
    inject(&b); // 第一轮：第 9 批尾部水位 9000>8192 触发 rotate（线上同款）
    assert!(b.get("acc6", 6000).unwrap().is_some(), "第一轮后 get 应在");

    let mut patch = HashMap::new();
    patch.insert("abalance".to_string(), serde_json::json!(123));
    b.update_many_with_txn("acc6", &[6000], &patch, None).unwrap();
    match b.get("acc6", 6000).unwrap() {
        Some(row) => {
            let ab = row.iter().find(|(k, _)| *k == "abalance").map(|(_, v)| format!("{v:?}"));
            assert!(ab.as_deref() == Some("I64(123)"), "值错: {ab:?}");
        }
        None => panic!("复现成功：水位 rotate 后 UPDATE 已入 pax 的 key → PK 读丢失"),
    }
}

// v11.6：线上 pr5 铁证——UPDATE 前该 key PK 读正常，UPDATE 后 PK 读失效
// （bitcask 层多出 1 行 aid=NULL）。本复现在【每次操作之间插入真实 PK 读】
// （线上 psql 序列：读→UPDATE→读→UPDATE→读），PK 读走 PaxBackend.get
// （含 hot_region touch 与 pax get_with_promote 的 promote 副作用）。
#[test]
fn read_update_read_interleave() {
    use pks_common::storage_backend::values_to_compact;
    let b = PaxBackend::new();
    b.create_table(&acc_entity6()).unwrap();
    let field_names: Vec<String> = acc_entity6().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&m, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("acc6", &refs).unwrap();
    }

    // 生产节奏：读 → UPDATE → 读 ×3
    let pk_read = |b: &PaxBackend, k: i64| -> bool {
        b.get("acc6", k).unwrap()
            .map(|r| r.iter().any(|(k2, v)| k2 == "aid" && !matches!(v, CompactValue::Null)))
            .unwrap_or(false)
    };
    let mut r0 = pk_read(&b, 4130);
    eprintln!("pre-read: {r0}");
    for v in [11i64, 22, 33] {
        let _ = pk_read(&b, 4130); // 生产每轮 UPDATE 前都有读
        let mut patch = HashMap::new();
        patch.insert("abalance".to_string(), serde_json::json!(v));
        b.update_many_with_txn("acc6", &[4130], &patch, None).unwrap();
        r0 = pk_read(&b, 4130);
        eprintln!("after SET {v}: pk_read={r0}");
        assert!(r0, "SET {v} 后 PK 读失效（线上同款）");
    }
}
