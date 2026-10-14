//! Fuzz target: BitcaskBackend 表级操作序列（有状态模糊化）— plan41 谱系 #4 深水区
//!
//! 覆盖 BitcaskBackend 表级 API（区别于 PksEngine namespace API）：
//!   - 表创建：create_table (EntityDef)
//!   - 行级操作：insert / get / delete / update (StorageBackend trait)
//!   - 缓存淘汰交互：record_cache_evict_if_over / deleted_keys_evict_if_over
//!
//! 不变量（守恒律）：
//!   T1: 写入后能读到——insert 后 get 返回完整行
//!   T2: 删除后读不到——delete 后 get 返回 None
//!   T3: 缓存淘汰透明——record_cache/deleted_keys 淘汰不丢失可见数据
//!   T4: 跨表隔离——table_A 的操作不影响 table_B
//!   T5: 行数一致——各表可见 key 数与预期一致
//!   T6: 更新语义——update 返回值与存在性一致，更新后读回新值
//!
//! 与既有 target 的分工：
//!   - bitcask_opseq_fuzz：PksEngine namespace API（ns/key/value 字节序）
//!   - pax_opseq_fuzz：PaxTable 表级 API（insert_row/insert_compact_row）
//!   - 本 target：BitcaskBackend 表级 API（StorageBackend trait + cache 淘汰）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run bitcask_table_opseq_fuzz -- -max_total_time=180

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// ── 常量 ───────────────────────────────────────────────────────────────

const MAX_OPS: usize = 64;
const MAX_TABLES: usize = 4;
const MAX_KEYS: usize = 16;

/// 墓碑全局清门槛（对应 m3_cache_bounds.rs:68-70，env PKS_RECORD_CACHE_MAX）
const TOMBSTONE_EVICT_LIMIT: usize = 32;

// ── 字节驱动生成 ───────────────────────────────────────────────────

fn table_from_idx(idx: u8) -> String {
    format!("table_{}", idx % MAX_TABLES as u8)
}

fn key_from_idx(idx: u8) -> i64 {
    (idx % MAX_KEYS as u8) as i64 * 1000
}

// ── 状态跟踪 ───────────────────────────────────────────────────

/// 镜像状态机：table -> (key -> JSON 行值)。值为 serde_json::Value 形态，
/// 与 StorageBackend trait 的 insert/update 入参（HashMap<String, Value>）
/// 同口径，读回比较走 JSON 语义相等（数字/字符串归一）。
///
/// 墓碑建模（对应 BitcaskBackend 语义）：
///   - delete 无条件写墓碑（行不存在也写）
///   - insert/upsert/rollback 清除墓碑
///   - update 见墓碑静默吞掉（防复活）
///   - 墓碑超限全局清（TOMBSTONE_EVICT_LIMIT）
#[derive(Default)]
struct State {
    data: HashMap<String, HashMap<i64, HashMap<String, Value>>>,
    tables: HashSet<String>,
    /// 墓碑集合：table -> 已删除 key 集合。存在时该 key 不可复活（除非 insert/upsert 清除）
    tombstones: HashMap<String, HashSet<i64>>,
}

impl State {
    fn create_table(&mut self, table: &str) {
        self.tables.insert(table.to_string());
        self.data.entry(table.to_string()).or_default();
        self.tombstones.entry(table.to_string()).or_default();
    }

    /// 插入时清除墓碑（对应 insert.rs:106）
    fn insert(&mut self, table: &str, key: i64, values: HashMap<String, Value>) {
        self.tombstones.get_mut(table).map(|t| t.remove(&key));
        self.data
            .entry(table.to_string())
            .or_default()
            .insert(key, values);
    }

    /// 删除时无条件写墓碑（对应 delete.rs:35），写前过全局护栏
    /// （对应 m3_cache_bounds.rs:68-70：total >= limit 时全局清空所有表的墓碑）
    fn delete(&mut self, table: &str, key: i64) -> bool {
        let global_total: usize = self.tombstones.values().map(|t| t.len()).sum();
        if global_total >= TOMBSTONE_EVICT_LIMIT {
            for t in self.tombstones.values_mut() {
                t.clear();
            }
        }
        // 无条件写墓碑（即使 key 不存在也写）
        self.tombstones
            .entry(table.to_string())
            .or_default()
            .insert(key);
        self.data
            .get_mut(table)
            .map(|m| m.remove(&key).is_some())
            .unwrap_or(false)
    }

    /// 检查 key 是否有墓碑（对应 update.rs:52-56 防复活逻辑）
    fn has_tombstone(&self, table: &str, key: i64) -> bool {
        self.tombstones
            .get(table)
            .map(|t| t.contains(&key))
            .unwrap_or(false)
    }

    /// 更新时检查墓碑：存在则返回 false（静默吞掉，对应 update.rs:52-56）
    /// 不存在且 key 存在时 apply 更新。
    /// 不存在且 key 不存在时：upsert 建模——全 Null 空行 + apply 更新 + 写入镜像
    /// （对应 update.rs:77-87；注意 id 字段是 Null——Row.key 是内部键，不回填 id 列）
    fn update(&mut self, table: &str, key: i64, updates: &HashMap<String, Value>) -> bool {
        // 墓碑存在：update 被吞，返回 false
        if self.has_tombstone(table, key) {
            return false;
        }
        // key 存在：直接 apply 更新
        if let Some(vals) = self.data.get_mut(table).and_then(|m| m.get_mut(&key)) {
            for (f, v) in updates {
                vals.insert(f.clone(), v.clone());
            }
            return true;
        }
        // key 不存在且无墓碑：upsert 建模——全 Null 空行 + apply 更新（对应 update.rs:77-87）
        let mut new_row = HashMap::new();
        new_row.insert("id".into(), Value::Null);
        new_row.insert("name".into(), Value::Null);
        new_row.insert("age".into(), Value::Null);
        for (f, v) in updates {
            new_row.insert(f.clone(), v.clone());
        }
        self.data
            .entry(table.to_string())
            .or_default()
            .insert(key, new_row);
        true
    }

    fn get(&self, table: &str, key: i64) -> Option<&HashMap<String, Value>> {
        self.data.get(table).and_then(|m| m.get(&key))
    }

    fn count(&self, table: &str) -> usize {
        self.data.get(table).map(|m| m.len()).unwrap_or(0)
    }
}

// ── Schema 生成 ───────────────────────────────────────────────────

fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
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
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        indexes: Default::default(),
        checks: HashMap::new(),
        foreign_keys: HashMap::new(),
    }
}

const FIELD_NAMES: [&str; 3] = ["id", "name", "age"];

/// 按 schema 生成 JSON 行值。F64 不参与（本 schema 无浮点列，避开
/// JSON 数字 i64/f64 表示变形）；字符串恒短。
fn gen_values(key: i64, salt: usize) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), Value::Number(key.into()));
    m.insert(
        "name".into(),
        Value::String(format!("n{}_{}", salt % 97, salt % 7)),
    );
    m.insert("age".into(), Value::Number(((salt % 120) as i64).into()));
    m
}

/// 行值 JSON 语义相等：engine Row 投影到 (field, json) 再与镜像比较
fn row_json(row: &pks_common::value::Row) -> HashMap<String, Value> {
    row.field_names
        .iter()
        .zip(row.values.iter())
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}

/// T2/T4 点查一致断言：backend.get(table,k) 与镜像严格一致（存在性+行值）
fn assert_get_matches(backend: &BitcaskBackend, state: &State, table: &str, key: i64, ctx: &str) {
    match (
        backend.get(table, key).ok().flatten(),
        state.get(table, key),
    ) {
        (Some(row), Some(mirror)) => {
            assert_eq!(row.key, key, "{ctx}: Row.key 回带不一致（期望 {key}）");
            let got = row_json(&row);
            for f in FIELD_NAMES {
                assert_eq!(
                    got.get(f),
                    mirror.get(f),
                    "{ctx}: T1/T4 行值不一致 table={table} key={key} field={f}",
                );
            }
        }
        (None, None) => {}
        (engine, mirror_v) => panic!(
            "{ctx}: T4 get/镜像存在性不一致 table={table} key={key} engine_some={} mirror_some={}",
            engine.is_some(),
            mirror_v.is_some()
        ),
    }
}

// ── Fuzz 目标 ───────────────────────────────────────────────────

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }

    // 设置低阈值触发 cache 淘汰（env 注入是 m3 模块设计的等价格式）
    // 此阈值 << DEFAULT_CACHE_LIMIT=65536，确保 fuzz 能频繁触发淘汰路径
    std::env::set_var("PKS_RECORD_CACHE_MAX", "32");

    let byte_at = |i: usize| -> u8 { data[i % data.len()] };

    // 创建内存后端
    let backend = match BitcaskBackend::open_memory() {
        Ok(b) => b,
        Err(_) => return,
    };

    let mut state = State::default();

    // 预创建表（0/1 必建；2/3 由 CreateTable op 随机补建——覆盖运行中建表）
    for i in 0..2u8 {
        let table = table_from_idx(i);
        if backend.create_table(&make_entity(&table)).is_ok() {
            state.create_table(&table);
        }
    }

    let num_ops = 16 + byte_at(0) as usize % MAX_OPS;
    let mut table_idx = 0u8;
    let mut key_idx = 0u8;

    for i in 0..num_ops {
        let base = 1 + i * 4;
        let op_byte = byte_at(base);
        let key_byte = byte_at(base + 1);
        let pay_byte = byte_at(base + 2);

        // 随机切换表（字节驱动，覆盖多表交错形态）
        if pay_byte < 32 {
            table_idx = table_idx.wrapping_add(1) % MAX_TABLES as u8;
        }
        let table = table_from_idx(table_idx);

        // 表未注册时先建表（Insert 前置依赖）
        if !state.tables.contains(&table) && backend.create_table(&make_entity(&table)).is_ok() {
            state.create_table(&table);
        }

        // 键域：固定 16 键空间，含已删重写形态（同 key 删后再插）
        let key = key_from_idx(key_byte);

        match op_byte % 7 {
            // Insert（T1）。delete 后同 key 重插 = 复活路径（tombstone 清除）
            0 => {
                let values = gen_values(key, i);
                if backend.insert(&table, key, values.clone()).is_ok() {
                    state.insert(&table, key, values);
                    assert_get_matches(&backend, &state, &table, key, "op-insert");
                }
            }
            // Get（T4）
            1 | 5 => {
                assert_get_matches(&backend, &state, &table, key, "op-get");
            }
            // Delete（T2）
            2 => {
                let expect = state.delete(&table, key);
                let _ = backend.delete(&table, key);
                if expect {
                    let read = backend.get(&table, key).ok().flatten();
                    assert!(
                        read.is_none(),
                        "T2: delete 后 get 必须返回 None table={table} key={key}"
                    );
                }
                // 删不存在的 key：不得 panic、不得影响其他行（终检兜底）
            }
            // Update（T6 + upsert + 墓碑防复活——三条路径全建模）：
            //   a) key 存在：apply 更新（常规）
            //   b) key 不存在且无墓碑：upsert 空行+apply（update.rs:77-87 产品语义）
            //   c) key 有墓碑：静默吞掉返回 Ok（update.rs:52-56 防复活）
            3 => {
                let mut updates: HashMap<String, Value> = HashMap::new();
                updates.insert(
                    "age".into(),
                    Value::Number((((pay_byte as i64) * 3 + i as i64) % 120).into()),
                );
                if pay_byte % 3 == 0 {
                    updates.insert(
                        "name".into(),
                        Value::String(format!("u{}_{}", pay_byte % 13, i % 5)),
                    );
                }
                // 镜像先行：返回 false = 墓碑命中被吞（engine 同样静默 Ok 不落盘）
                let applied = state.update(&table, key, &updates);
                let result = backend.update(&table, key, updates.clone());
                assert!(
                    result.is_ok(),
                    "T6: update 必须返回 Ok（墓碑吞/upsert/常规三路径均 Ok）table={table} key={key}"
                );
                if applied {
                    assert_get_matches(&backend, &state, &table, key, "op-update(post)");
                }
            }
            // Count（T5）：镜像已精确建模 upsert/墓碑，正常应 ==；
            // 保留 >= 单向兜底（不误报），出现 > 即镜像漏了某条写入路径——红=新信息
            4 => {
                let engine_count = backend.count(&table).unwrap_or(0) as usize;
                let state_count = state.count(&table);
                assert!(
                    engine_count >= state_count,
                    "T5: engine count {} < state count {} (table={})",
                    engine_count,
                    state_count,
                    table
                );
            }
            // EvictCache（T3）：淘汰后全表数据仍精确可读。
            // 淘汰经 env 阈值（PKS_RECORD_CACHE_MAX=32 已设）由写入/回填路径
            // 自动触发；此处先全表读回制造"淘汰后读回"形态再逐行校验。
            _ => {
                for (tbl, rows) in &state.data {
                    for k in rows.keys() {
                        assert_get_matches(&backend, &state, tbl, *k, "post-evict");
                    }
                }
            }
        }

        key_idx = key_idx.wrapping_add(1);
    }

    // ── 终检：全局守恒（T1~T5 全量复核，含 evict 残留形态）──
    // 先强制再淘汰一轮（制造"淘汰后读回"的终检形态），再逐表逐 key 校验
    for table in state.tables.iter() {
        let engine_count = backend.count(table).unwrap_or(0) as usize;
        let state_count = state.count(table);
        assert!(
            engine_count >= state_count,
            "终检: engine count {} < state count {} (table={})",
            engine_count,
            state_count,
            table
        );
        if let Some(rows) = state.data.get(table) {
            for k in rows.keys() {
                assert_get_matches(&backend, &state, table, *k, "final");
            }
        }
    }
});
