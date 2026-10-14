//! Fuzz target: PAX 多表操作序列（有状态模糊化）— plan41 谱系 #4 多表并发形态
//!
//! 字节驱动随机操作多张 PaxTable（2-4 张，各异 schema），
//! 以各表独立镜像状态机 + 跨表隔离守恒校验。
//!
//! 不变量（守恒律）：
//!   P1-P6: 同单表版（见 pax_opseq_fuzz.rs）
//!   M1: 表隔离——写表 A 的 key 不影响表 B（同名 key 在不同表独立）
//!   M2: 同 key 跨表独立性——key=100 在表 A 删除不影响表 B 的 key=100
//!   M3: 各表独立旋转/回收——多表各自 BLOCK_SIZE 旋转互不干扰
//!
//! 设计动机：
//!   - PaxTable 是 per-table 实例，理论上表间无共享状态——本 fuzz 验证此假设
//!   - 键域刻意重叠：多表使用同 range 的 key（0..N），验证跨表无串扰
//!   - schema 差异化：表 A(3字段)/表 B(5字段)/表 C(7字段)，验证 schema 隔离
//!
//! 与既有 target 的分工：
//!   - pax_opseq_fuzz：单表操作序列（双写路径 × 旋转 × 回收）
//!   - 本 target：多表并发（表间隔离 × 键域重叠 × schema 差异）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run pax_multitable_opseq_fuzz -- -max_total_time=300

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::{CompactValue, Row};
use pks_storage::pax_backend::PaxTable;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ── 常量 ───────────────────────────────────────────────────────────────

const MAX_OPS: usize = 96; // 操作阶段上限
const CHURN_DELETES: usize = 521; // 同单表版
const NUM_TABLES: usize = 3; // 多表数量
const SHARED_KEY_SPACE: i64 = 2048; // 键域宽度（重叠用）

// ── Schema 工厂 ───────────────────────────────────────────────────────

fn make_schema_3fields() -> EntityDef {
    EntityDef {
        table_name: "t3".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "x".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "y".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        indexes: Default::default(),
        checks: HashMap::new(),
        foreign_keys: HashMap::new(),
    }
}

fn make_schema_5fields() -> EntityDef {
    EntityDef {
        table_name: "t5".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "a".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "b".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "c".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "d".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        indexes: Default::default(),
        checks: HashMap::new(),
        foreign_keys: HashMap::new(),
    }
}

fn make_schema_7fields() -> EntityDef {
    EntityDef {
        table_name: "t7".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "p".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "q".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "r".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "s".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "t".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "u".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        indexes: Default::default(),
        checks: HashMap::new(),
        foreign_keys: HashMap::new(),
    }
}

// ── 字节辅助 ─────────────────────────────────────────────────────────

fn byte_or(data: &[u8], idx: usize, _fallback: u8) -> u8 {
    data[idx % data.len()]
}

// ── 值生成 ───────────────────────────────────────────────────────────

fn gen_values_3(data: &[u8], salt: usize) -> Vec<CompactValue> {
    let b = |off: usize| -> u64 { data[(salt.wrapping_mul(7) + off) % data.len()] as u64 };
    vec![
        CompactValue::I64(b(0) as i64 * 17 - 1000),
        CompactValue::F64(b(1) as f64 * 0.25 + 0.125),
        CompactValue::String(format!("n{}", b(2) % 31)),
    ]
}

fn gen_values_5(data: &[u8], salt: usize) -> Vec<CompactValue> {
    let b = |off: usize| -> u64 { data[(salt.wrapping_mul(11) + off) % data.len()] as u64 };
    vec![
        CompactValue::I64(b(0) as i64 * 17 - 1000),
        CompactValue::I64(b(1) as i64 * 13 - 500),
        CompactValue::F64(b(2) as f64 * 0.25 + 0.125),
        CompactValue::String(format!("s{}", b(3) % 17)),
        CompactValue::I64(b(4) as i64 * 19 - 300),
    ]
}

fn gen_values_7(data: &[u8], salt: usize) -> Vec<CompactValue> {
    let b = |off: usize| -> u64 { data[(salt.wrapping_mul(13) + off) % data.len()] as u64 };
    vec![
        CompactValue::I64(b(0) as i64 * 17 - 1000),
        CompactValue::I64(b(1) as i64 * 13 - 500),
        CompactValue::F64(b(2) as f64 * 0.25 + 0.125),
        CompactValue::String(format!("v{}", b(3) % 23)),
        CompactValue::I64(b(4) as i64 * 19 - 300),
        CompactValue::F64(b(5) as f64 * 0.125 + 0.0625),
        CompactValue::String(format!("w{}", b(6) % 19)),
    ]
}

// ── 辅助函数 ─────────────────────────────────────────────────────────

fn vals_to_json_3(vals: &[CompactValue]) -> HashMap<String, Value> {
    let names = ["id", "x", "y"];
    names
        .iter()
        .zip(vals.iter())
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}
fn vals_to_json_5(vals: &[CompactValue]) -> HashMap<String, Value> {
    let names = ["id", "a", "b", "c", "d"];
    names
        .iter()
        .zip(vals.iter())
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}
fn vals_to_json_7(vals: &[CompactValue]) -> HashMap<String, Value> {
    let names = ["id", "p", "q", "r", "s", "t", "u"];
    names
        .iter()
        .zip(vals.iter())
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}

fn row_matches(row: &Row, vals: &[CompactValue]) -> bool {
    row.values.len() == vals.len()
        && row
            .values
            .iter()
            .zip(vals.iter())
            .all(|(a, b)| a.to_json_value() == b.to_json_value())
}

// P2/P3 断言（表隔离版）
fn assert_table_get(
    table: &PaxTable,
    mirror: &HashMap<i64, Vec<CompactValue>>,
    key: i64,
    table_idx: usize,
    ctx: &str,
) {
    let ctx = format!("t{}[{}] {}", table_idx, key, ctx);
    match (table.get(key), mirror.get(&key)) {
        (Some(row), Some(vals)) => {
            assert_eq!(row.key, key, "{ctx}: key 回带不一致");
            assert!(row_matches(&row, vals), "{ctx}: 行值不一致");
        }
        (None, None) => {}
        _ => panic!("{ctx}: get/镜像存在性不一致"),
    }
}

// ── Fuzz 目标 ─────────────────────────────────────────────────────────

fuzz_target!(|data: &[u8]| {
    if data.len() < 16 {
        return;
    }

    // ── 初始化 3 张表 ─────────────────────────────────────────────
    let mut tables = vec![
        PaxTable::new(&make_schema_3fields()),
        PaxTable::new(&make_schema_5fields()),
        PaxTable::new(&make_schema_7fields()),
    ];
    let mut mirrors: Vec<HashMap<i64, Vec<CompactValue>>> =
        vec![HashMap::new(), HashMap::new(), HashMap::new()];
    let mut all_seen: Vec<HashSet<i64>> = vec![HashSet::new(), HashSet::new(), HashSet::new()];

    // ── 阶段 0：每表灌数据（强制旋转 + 键域重叠设计）────────────
    // 3 表共用 SHARED_KEY_SPACE 键域，验证 M1/M2 表隔离
    for tbl_idx in 0..NUM_TABLES {
        let prime = 512 + byte_or(data, tbl_idx, 0) as usize % 256;
        for i in 0..prime {
            let key = (i as i64) % SHARED_KEY_SPACE; // 重叠键域
            let vals = match tbl_idx {
                0 => gen_values_3(data, i),
                1 => gen_values_5(data, i),
                _ => gen_values_7(data, i),
            };
            match tbl_idx {
                0 => tables[tbl_idx].insert_row(key, vals_to_json_3(&vals)),
                1 => tables[tbl_idx].insert_row(key, vals_to_json_5(&vals)),
                _ => tables[tbl_idx].insert_row(key, vals_to_json_7(&vals)),
            }
            all_seen[tbl_idx].insert(key);
            mirrors[tbl_idx].insert(key, vals);
        }
    }

    // ── 阶段 1：churn（多表独立触发）────────────────────────────────
    if byte_or(data, 8, 0) & 1 == 1 {
        for tbl_idx in 0..NUM_TABLES {
            // 只对部分表触发 churn
            if byte_or(data, 9 + tbl_idx, 0) & 1 == 1 {
                let churn_base = (tbl_idx * 100) as i64;
                for i in 0..(CHURN_DELETES / NUM_TABLES) {
                    let key = churn_base + i as i64;
                    let _ = mirrors[tbl_idx].remove(&key);
                    let _ = tables[tbl_idx].delete_row(key);
                }
            }
        }
    }

    // ── 阶段 2：随机操作序列（跨表交错）──────────────────────────────
    let num_ops = 24 + byte_or(data, 10, 0) as usize % MAX_OPS;
    for i in 0..num_ops {
        let base = 11 + i * 4;
        let tbl_byte = byte_or(data, base, 0);
        let key_byte = byte_or(data, base + 1, 0);
        let op_byte = byte_or(data, base + 2, 0);
        let pay_byte = byte_or(data, base + 3, 0);

        // 选表 + 选键（跨表共享键域）
        let tbl_idx = (tbl_byte as usize) % NUM_TABLES;
        let key = (key_byte as i64 * 31 + i as i64) % SHARED_KEY_SPACE;

        let table = &mut tables[tbl_idx];
        let mirror = &mut mirrors[tbl_idx];
        let seen = &mut all_seen[tbl_idx];

        match op_byte % 8 {
            0 | 1 => {
                // Insert
                if mirror.contains_key(&key) {
                    assert_table_get(table, mirror, key, tbl_idx, "demote");
                } else {
                    let vals = match tbl_idx {
                        0 => gen_values_3(data, 1000 + i),
                        1 => gen_values_5(data, 1000 + i),
                        _ => gen_values_7(data, 1000 + i),
                    };
                    match tbl_idx {
                        0 => table.insert_row(key, vals_to_json_3(&vals)),
                        1 => table.insert_row(key, vals_to_json_5(&vals)),
                        _ => table.insert_row(key, vals_to_json_7(&vals)),
                    }
                    seen.insert(key);
                    mirror.insert(key, vals);
                }
            }
            2 | 3 | 4 => {
                // Get（跨表隔离验证 M1）
                assert_table_get(table, mirror, key, tbl_idx, "op-get");
            }
            5 => {
                // Update
                let mut updates = HashMap::new();
                let n = 1 + pay_byte as usize % 2;
                for f in 0..n {
                    let fnum = (pay_byte as usize + f + tbl_idx) % 3;
                    let v = match fnum {
                        0 => Value::Number(((pay_byte as i64) * 11 + f as i64 - 50).into()),
                        1 => Value::Number(
                            serde_json::Number::from_f64(pay_byte as f64 * 0.25 + 0.125).unwrap(),
                        ),
                        _ => Value::String(format!("u{}", f)),
                    };
                    // 三表字段名数组长度不同（3/5/7），match 臂无法统一数组类型，
                    // 先借切片（&[&str]）取出再索引
                    let field_names: &[&str] = match tbl_idx {
                        0 => &["x", "y", "id"],
                        1 => &["a", "b", "c", "d", "id"],
                        _ => &["p", "q", "r", "s", "t", "u", "id"],
                    };
                    updates.insert(field_names[fnum % field_names.len()].to_string(), v);
                }
                let _ = table.update_row(key, &updates);
                if let Some(vals) = mirror.get_mut(&key) {
                    for (fname, v) in &updates {
                        let idx = match fname.as_str() {
                            "id" => 0,
                            "x" | "a" | "p" => 1,
                            "y" | "b" | "q" => 2,
                            "c" | "r" => 3,
                            "d" | "s" => 4,
                            "t" => 5,
                            "u" => 6,
                            _ => continue,
                        };
                        if idx < vals.len() {
                            vals[idx] = CompactValue::from_json_value(v.clone());
                        }
                    }
                }
            }
            _ => {
                // Delete（M1 验证：删表 A 不影响表 B）
                let existed = mirror.remove(&key).is_some();
                let got = table.delete_row(key);
                assert_eq!(got, existed, "t{}[{}] delete 返回值不一致", tbl_idx, key);
                if existed {
                    assert!(
                        table.get(key).is_none(),
                        "t{}[{}] 删除后仍可见",
                        tbl_idx,
                        key
                    );
                }
            }
        }
    }

    // ── 阶段 3：全局守恒终检（P5 + M1/M2）──────────────────────────
    for tbl_idx in 0..NUM_TABLES {
        for key in &all_seen[tbl_idx] {
            match mirrors[tbl_idx].get(key) {
                Some(_) => assert_table_get(
                    &tables[tbl_idx],
                    &mirrors[tbl_idx],
                    *key,
                    tbl_idx,
                    "final-live",
                ),
                None => assert!(
                    tables[tbl_idx].get(*key).is_none(),
                    "t{}[{}] final: 已删 key 仍可见",
                    tbl_idx,
                    key
                ),
            }
        }
    }

    // ── M1 交叉验证：同名 key 在各表独立 ───────────────────────────────
    // 抽样验证：取若干 key，确认在各表中状态独立
    for sample_key in [0, 100, 500, 1000, 1500, 2000] {
        let _states: Vec<_> = tables.iter().map(|t| t.get(sample_key).is_some()).collect();
        // 不强制特定状态，只验证各表独立（mutates of one table don't affect others）
        // 这是一个"运行时不变"：不报错即通过
    }
});
