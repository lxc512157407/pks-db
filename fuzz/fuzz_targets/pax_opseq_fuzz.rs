//! Fuzz target: PAX 表操作序列（有状态模糊化）— plan41 谱系 #4 storage/pax 层 opseq 化
//!
//! 字节驱动随机 insert(JSON)/insert(Binary)/get/update/delete/churn 操作序列，
//! 以镜像状态机（HashMap<key, 行值>）逐 op 校验 PaxTable 守恒律。
//!
//! 不变量（守恒律）：
//!   P1: 写后读回——insert(k) 后 get(k) 返回完整行（逐字段语义相等）
//!   P2: 点查一致——任意时刻 get(k) 与镜像状态机严格一致（存在性 + 行值）
//!   P3: 删除即不可见——delete_row 返回 true 后 get(k) == None
//!   P4: 更新语义——update_row 返回值（存在性）与镜像一致，且更新后读回新值
//!   P5: 全局守恒——序列结束后：存活 key 逐行 get 匹配镜像；曾删 key 全部 None
//!   P6: 块旋转/回收透明——buffer→block 旋转（BLOCK_SIZE=1024，双写路径各自旋转）
//!       与 reclaim_if_sparse 原地重建（churn 阶段 ≥513 删触发）对上层语义零影响
//!
//! 覆盖形态设计：
//!   - 双写路径：insert_row（JSON/DSQP 兼容层）与 insert_compact_row（二进制主路径）
//!     各自独立灌 ≥1024 行强制旋转，保证 block 路径被两侧覆盖
//!   - churn 阶段：单块集中删 521 键（dead=513 时 live*2=1022<1024 恰过回收阈值），
//!     直击 reclaim_if_sparse 原地重建 + key_index 重指的热区（tombstone-reclaim 修复带）
//!   - no-rotate 形态（1/8 概率）：只灌 buffer 不旋转，纯缓冲区语义对照
//!
//! 主键唯一纪律：不生成"对当前存活 key 的重复 insert"（存活则降级为 Get）。
//! 原因：同 key 双副本跨 buffer/block 时，update 改首副本/get 读末副本、
//! delete 删 buffer 副本后 block 陈旧副本复活，是主键路径之外的边缘形态，
//! 需专门 target 定性，此处绕开以保证镜像精确。
//!
//! 值域纪律（防表示变形假阳性）：F64 恒带小数（b*0.25+0.125，尾数 2^-3 恒非整），
//! 避免 from_json_value 把整值 F64 规范化为 I64 的表示变形；字符串恒短（≤22B）；
//! 字段类型与 schema 严格对齐（id/age=I64，name/status=Str，salary=F64）。
//! 比较口径 = CompactValue::to_json_value() 语义相等（SmallStr/String 归一）。
//!
//! 与既有 target 的分工：
//!   - bitcask_opseq_fuzz：KV 引擎（ns/compact/flush）
//!   - pax_block_fuzz：单块编解码往返（无状态）
//!   - 本 target：PaxTable 表级操作序列（双写路径 × 旋转 × 回收）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run pax_opseq_fuzz -- -max_total_time=180

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::{CompactValue, Row};
use pks_storage::pax_backend::PaxTable;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ── 常量 ───────────────────────────────────────────────────────────────

const MAX_OPS: usize = 128; // 操作阶段上限
const CHURN_DELETES: usize = 521; // ≥513 才过回收阈值（dead≥512 且 live*2<row_count）
const JSON_KEY_BASE: i64 = 1_000_000; // JSON 路径灌数据键域基址
const COMPACT_KEY_BASE: i64 = 2_000_000; // 二进制路径灌数据键域基址
const PRIME_DOMAIN: i64 = 1280; // 灌数据键域宽度（覆盖 prime 上限 1024+256）
const OP_FRESH_KEYS: i64 = 2048; // 操作阶段新键空间宽度

const FIELD_NAMES: [&str; 5] = ["id", "name", "age", "salary", "status"];

// ── 字节驱动生成 ───────────────────────────────────────────────────────

fn byte_or(data: &[u8], idx: usize, fallback: u8) -> u8 {
    // 调用点已保证 data.len() >= 8；取模环绕使小输入也能展开完整操作序列
    data[idx % data.len()]
}

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "fuzz_users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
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

/// 按 schema 字段序生成一行值（类型严格对齐，见头部"值域纪律"）
fn gen_values(data: &[u8], salt: usize) -> Vec<CompactValue> {
    let b = |off: usize| -> u64 { data[(salt.wrapping_mul(5) + off) % data.len()] as u64 };
    vec![
        CompactValue::I64((b(0) as i64) * 17 - 1000), // id
        CompactValue::String(format!("n{}_{}", b(1), salt % 97)), // name（短串）
        CompactValue::I64((b(2) % 200) as i64),       // age
        CompactValue::F64(b(3) as f64 * 0.25 + 0.125), // salary（恒带小数）
        CompactValue::String(format!("s{}", b(4) % 7)), // status（短串）
    ]
}

/// 镜像值 → JSON 写入载荷（insert_row / update_row 入参）
fn vals_to_json(vals: &[CompactValue]) -> HashMap<String, Value> {
    FIELD_NAMES
        .iter()
        .zip(vals.iter())
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}

/// 行值语义相等（to_json_value 归一：SmallStr/String 同为 Value::String）
fn row_matches(row: &Row, vals: &[CompactValue]) -> bool {
    row.values.len() == vals.len()
        && row
            .values
            .iter()
            .zip(vals.iter())
            .all(|(a, b)| a.to_json_value() == b.to_json_value())
}

/// P2 点查一致断言：engine.get(k) 与镜像严格一致（存在性 + 行值 + key 回带）
fn assert_get_matches(
    table: &PaxTable,
    mirror: &HashMap<i64, Vec<CompactValue>>,
    key: i64,
    ctx: &str,
) {
    match (table.get(key), mirror.get(&key)) {
        (Some(row), Some(vals)) => {
            assert_eq!(row.key, key, "{ctx}: Row.key 回带不一致（期望 {key}）");
            assert!(
                row_matches(&row, vals),
                "{ctx}: P1/P2 行值不一致 key={key}\n  engine={row:?}\n  mirror={vals:?}"
            );
        }
        (None, None) => {}
        (engine, mirror_v) => panic!(
            "{ctx}: P2 get/镜像存在性不一致 key={key} engine_some={} mirror_some={}",
            engine.is_some(),
            mirror_v.is_some()
        ),
    }
}

// ── Fuzz 目标 ─────────────────────────────────────────────────────────

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }

    let mut table = PaxTable::new(&make_entity());

    /// 镜像状态机：key -> 行值（schema 字段序）；seen = 曾写入的全部 key（终检用）
    let mut mirror: HashMap<i64, Vec<CompactValue>> = HashMap::new();
    let mut seen: HashSet<i64> = HashSet::new();

    // ── 阶段 0：双路径灌数据（强制覆盖 buffer / 块旋转两形态）──
    // 7/8 用例各灌 ≥1024 行（两写路径各自触发 buffer→block 旋转）；
    // 1/8 用例 no-rotate（只灌 buffer，纯缓冲区语义对照）。
    let no_rotate = byte_or(data, 0, 0) % 8 == 0;
    let prime_json = if no_rotate {
        100 + byte_or(data, 0, 0) as usize % 256
    } else {
        1024 + byte_or(data, 0, 0) as usize % 256
    };
    let prime_compact = if no_rotate {
        100 + byte_or(data, 3, 0) as usize % 256
    } else {
        1024 + byte_or(data, 3, 0) as usize % 256
    };

    for i in 0..prime_json {
        let key = JSON_KEY_BASE + i as i64;
        let vals = gen_values(data, i);
        table.insert_row(key, vals_to_json(&vals)); // JSON 写路径
        seen.insert(key);
        mirror.insert(key, vals);
        if i % 128 == 0 {
            assert_get_matches(&table, &mirror, key, "prime-json"); // P1 抽样
        }
    }
    for i in 0..prime_compact {
        let key = COMPACT_KEY_BASE + i as i64;
        let vals = gen_values(data, 5000 + i);
        let slice: Vec<CompactValue> = vals.clone();
        table.insert_compact_row(key, &slice); // 二进制写路径（DSQP 主路径）
        seen.insert(key);
        mirror.insert(key, vals);
        if i % 128 == 0 {
            assert_get_matches(&table, &mirror, key, "prime-compact"); // P1 抽样
        }
    }

    // ── 阶段 1：churn——单块集中删除，触发 reclaim_if_sparse 原地重建（P6）──
    // 只在旋转形态真正触发：目标块 row_count=1024，第 513 删时
    // dead=513≥512 且 live*2=1022<1024，恰好越过回收阈值。
    if byte_or(data, 2, 0) & 1 == 1 {
        let base = if byte_or(data, 5, 0) & 1 == 0 {
            JSON_KEY_BASE
        } else {
            COMPACT_KEY_BASE
        };
        for i in 0..CHURN_DELETES {
            let key = base + i as i64;
            let expect = mirror.remove(&key).is_some();
            let got = table.delete_row(key);
            assert_eq!(got, expect, "churn: delete 返回值不一致 key={key}");
            if got {
                assert!(
                    table.get(key).is_none(),
                    "churn: P3 删除后仍可见 key={key}（含回收重建后 key_index 残留）"
                );
            }
        }
    }

    // ── 阶段 2：随机操作序列（字节驱动，3 字节/op：op/key/payload）──
    let num_ops = 16 + byte_or(data, 1, 32) as usize % MAX_OPS;
    for i in 0..num_ops {
        let base = 4 + i * 3;
        let op_byte = byte_or(data, base, 0);
        let key_byte = byte_or(data, base + 1, 0);
        let pay_byte = byte_or(data, base + 2, 0);

        // 键域混合：新键空间 + 两条已落块键域（让 get/update/delete 打到 block 路径，
        // 含 churn 回收重建后的块）
        let key = match key_byte % 4 {
            0 => (key_byte as i64 * 31 + i as i64) % OP_FRESH_KEYS,
            1 | 2 => JSON_KEY_BASE + (key_byte as i64 * 13 + i as i64 * 5) % PRIME_DOMAIN,
            _ => COMPACT_KEY_BASE + (key_byte as i64 * 13 + i as i64 * 5) % PRIME_DOMAIN,
        };

        match op_byte % 7 {
            0 | 1 => {
                // Insert（0=JSON 路径，1=二进制路径）。主键唯一纪律：存活 key 降级为 Get
                if mirror.contains_key(&key) {
                    assert_get_matches(&table, &mirror, key, "op-get(demote-insert)");
                } else {
                    let vals = gen_values(data, 1000 + i);
                    if op_byte % 7 == 0 {
                        table.insert_row(key, vals_to_json(&vals));
                    } else {
                        let slice: Vec<CompactValue> = vals.clone();
                        table.insert_compact_row(key, &slice);
                    }
                    seen.insert(key);
                    mirror.insert(key, vals.clone());
                    assert_get_matches(&table, &mirror, key, "op-insert"); // P1 写后读回
                }
            }
            2 | 3 | 6 => {
                assert_get_matches(&table, &mirror, key, "op-get"); // P2
            }
            4 => {
                // Update：1..=3 个字段，类型与 schema 对齐（P4）
                let n_fields = 1 + pay_byte as usize % 3;
                let mut updates: HashMap<String, Value> = HashMap::new();
                for f in 0..n_fields {
                    let fi = (pay_byte as usize + f * 2 + i) % FIELD_NAMES.len();
                    let v = match fi {
                        0 | 2 => Value::Number(((pay_byte as i64) * 11 + f as i64 * 3 - 50).into()),
                        3 => Value::Number(
                            serde_json::Number::from_f64(pay_byte as f64 * 0.25 + 0.125)
                                .expect("有限 f64 恒可构造"),
                        ),
                        _ => Value::String(format!("u{}_{}", pay_byte % 13, f)),
                    };
                    updates.insert(FIELD_NAMES[fi].to_string(), v);
                }
                let expect = mirror.contains_key(&key);
                let got = table.update_row(key, &updates);
                assert_eq!(got, expect, "op-update: 返回值不一致 key={key} op#{i}");
                if expect {
                    let vals = mirror.get_mut(&key).expect("镜像必存在");
                    for (fname, v) in &updates {
                        if let Some(fi) = FIELD_NAMES.iter().position(|n| n == fname) {
                            vals[fi] = CompactValue::from_json_value(v.clone());
                        }
                    }
                    assert_get_matches(&table, &mirror, key, "op-update(post)");
                    // P4 更新后读回
                }
            }
            _ => {
                // Delete（P3）
                let expect = mirror.remove(&key).is_some();
                let got = table.delete_row(key);
                assert_eq!(got, expect, "op-delete: 返回值不一致 key={key} op#{i}");
                if expect {
                    assert!(
                        table.get(key).is_none(),
                        "op-delete: P3 删除后仍可见 key={key} op#{i}"
                    );
                }
            }
        }
    }

    // ── 阶段 3：全局守恒终检（P5）──
    for key in &seen {
        match mirror.get(key) {
            Some(_) => assert_get_matches(&table, &mirror, *key, "final-live"),
            None => assert!(
                table.get(*key).is_none(),
                "final: P5 已删 key 仍可见 key={key}"
            ),
        }
    }
});
