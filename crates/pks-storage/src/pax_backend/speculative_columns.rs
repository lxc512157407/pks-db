//! 投机列拼装：写入路径旁路预构建（喂-拼-取-弃）
//!
//! 机制：单行写入（insert_binary/replace_binary）在写 bitcask 热区的同时，
//! 把行喂入本结构；staging 攒满 chunk 后经 rayon 异步预拼 PaxBlock（复用
//! `PaxTable::build_block_generic`，schema 驱动零推断）。rotate_hot_to_cold
//! 时若投机器 key 集合与热区扫描结果一致，直接用预拼 block，跳过 V2/V3
//! 解码 + rebuild；不一致（发生过 update/delete/replay 绕行）或 schema
//! 变更则整体丢弃、回退原路径——投机产物是死时间产物，正确性零依赖。
//!
//! 并发模型：`take` 先从全局表 remove 整个 TableSpec（此后喂入方再写会
//! 建新实例，自然形成 epoch 边界），再等在途拼列任务归零后独占收割；
//! 喂入/失效在请求线程（DashMap 原子语义），拼列在 rayon 池（持有
//! Arc<BuildState>，完成时计数递减 + notify）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use dashmap::DashMap;
use pks_common::entity::FieldType;
use pks_common::value::CompactValue;

use super::pax_blocks::PaxBlock;
use super::pax_table::PaxTable;

/// 触发异步拼列的 staging 行数阈值
const SPEC_CHUNK: usize = 256;

/// staging 行类型（避免 tuple 嵌套泛型解析歧义）
type StagingRow = (i64, Vec<CompactValue>);
type StagingRows = Vec<StagingRow>;

/// schema 快照：field_names 用 PaxTable 的 Arc（零 clone）；列数变化 = DDL = 丢弃重建
#[derive(Clone)]
struct SchemaSnapshot {
    field_names: Arc<Vec<String>>,
    field_types: Vec<FieldType>,
}

/// 拼列任务状态（Arc 包装进 rayon 闭包）
struct BuildState {
    built: Mutex<Vec<PaxBlock>>,
    built_rows: AtomicU64,
    building: Mutex<usize>,
    build_cv: Condvar,
}

impl BuildState {
    fn new() -> Self {
        Self {
            built: Mutex::new(Vec::new()),
            built_rows: AtomicU64::new(0),
            building: Mutex::new(0),
            build_cv: Condvar::new(),
        }
    }
}

/// 单表投机状态（全局表中按表名持有 Arc）
struct TableSpec {
    schema: Mutex<Option<SchemaSnapshot>>,
    /// 暂存行（key → 整行 CompactValue，同 key 覆盖 = LWW）
    staging: DashMap<i64, Vec<CompactValue>>,
    /// 拼列任务状态（Arc 包装，spawn 时 clone）
    build: Arc<BuildState>,
}

impl TableSpec {
    fn new() -> Self {
        Self {
            schema: Mutex::new(None),
            staging: DashMap::new(),
            build: Arc::new(BuildState::new()),
        }
    }

    /// 捕获/校验 schema：None → 捕获；列数不一致（DDL）→ true 表示需丢弃重建
    fn schema_drifted(&self, names: &Arc<Vec<String>>, types: &[FieldType]) -> bool {
        let mut guard = self.schema.lock().unwrap();
        match guard.as_ref() {
            None => {
                *guard = Some(SchemaSnapshot {
                    field_names: Arc::clone(names),
                    field_types: types.to_vec(),
                });
                false
            }
            Some(s) => s.field_names.len() != names.len(),
        }
    }

    /// 喂入整行（insert/replace 同语义：LWW 覆盖）。返回 true = 已接收。
    /// 调用方持有全局 fed 计数：新 key 净增 1，覆盖不减。
    fn feed(&self, key: i64, values: Vec<CompactValue>) -> bool {
        if self.staging.insert(key, values).is_some() {
            return false; // 覆盖旧值，净行数不变
        }
        true
    }

    /// 失效单 key（update 部分列会造出不完整行 / delete）
    fn invalidate(&self, key: i64) -> bool {
        self.staging.remove(&key).is_some()
    }

    /// staging 攒满则取一个 chunk 异步拼列（feed 路径调用）
    fn trigger_build_if_full(&self) {
        if self.staging.len() < SPEC_CHUNK {
            return;
        }
        // 先克隆候选（DashMap iter 期间不能 remove），再原子 remove 防并发重复
        let mut picked: Vec<i64> = Vec::with_capacity(SPEC_CHUNK);
        for e in self.staging.iter() {
            if picked.len() >= SPEC_CHUNK {
                break;
            }
            picked.push(*e.key());
        }
        let mut rows: StagingRows = Vec::with_capacity(picked.len());
        for k in picked {
            if let Some((_, v)) = self.staging.remove(&k) {
                rows.push((k, v));
            }
        }
        if rows.len() < SPEC_CHUNK / 4 {
            // 并发下被抢走大半，太碎不值得起任务；行放回 staging
            for (k, v) in rows {
                self.staging.insert(k, v);
            }
            return;
        }

        let schema = {
            let guard = self.schema.lock().unwrap();
            guard.as_ref().cloned()
        };
        let Some(schema) = schema else {
            for (k, v) in rows {
                self.staging.insert(k, v);
            }
            return;
        };
        let nrows = rows.len() as u64;

        // Arc 克隆进闭包，满足 'static 要求
        let build = Arc::clone(&self.build);
        *build.building.lock().unwrap() += 1;
        let staging_rows = rows.len();

        rayon::spawn(move || {
            let block =
                PaxTable::build_block_generic(&rows, &schema.field_names, &schema.field_types);
            build.built.lock().unwrap().push(block);
            build.built_rows.fetch_add(nrows, Ordering::Relaxed);
            let mut b = build.building.lock().unwrap();
            *b -= 1;
            if *b == 0 {
                build.build_cv.notify_all();
            }
        });
    }

    /// 收割：等待在途拼列归零后全量取走（调用方已 remove，本实例独占）
    fn take_all(self: &Arc<Self>) -> (Vec<PaxBlock>, StagingRows) {
        {
            let b = self.build.building.lock().unwrap();
            if *b > 0 {
                let mut b = self
                    .build
                    .build_cv
                    .wait_timeout(b, std::time::Duration::from_millis(5))
                    .unwrap()
                    .0;
                while *b > 0 {
                    b = self
                        .build
                        .build_cv
                        .wait_timeout(b, std::time::Duration::from_millis(5))
                        .unwrap()
                        .0;
                }
            }
        }
        let blocks = std::mem::take(&mut *self.build.built.lock().unwrap());
        let staging: StagingRows = self
            .staging
            .iter()
            .map(|e| (*e.key(), e.value().clone()))
            .collect();
        self.staging.clear();
        (blocks, staging)
    }

    /// 当前净持有行数（staging + built）
    fn len(&self) -> u64 {
        self.staging.len() as u64 + self.build.built_rows.load(Ordering::Relaxed)
    }
}

/// 投机列拼装全局管理器（PaxBackend 实例字段，与 HotRegionManager 平级）
pub struct SpeculativeColumns {
    tables: DashMap<String, Arc<TableSpec>>,
    /// 全局净持有行数（内存上限门：超限停喂）
    fed: AtomicU64,
    max_rows: u64,
}

impl SpeculativeColumns {
    pub fn new(max_rows: u64) -> Self {
        Self {
            tables: DashMap::new(),
            fed: AtomicU64::new(0),
            max_rows,
        }
    }

    /// 喂入整行写入（insert_binary / replace_binary；update 是部分列，走 invalidate）。
    /// schema 由调用方从 PaxTable 权威取（field_names_arc 复用 Arc）。
    /// 超内存上限或 schema 漂移时静默丢弃（回退原路径，不亏）。
    pub fn feed_insert(
        &self,
        table: &str,
        key: i64,
        values: Vec<CompactValue>,
        field_names: &Arc<Vec<String>>,
        field_types: &[FieldType],
    ) {
        if self.fed.load(Ordering::Relaxed) >= self.max_rows {
            return;
        }
        let spec = Arc::clone(
            self.tables
                .entry(table.to_string())
                .or_insert_with(|| Arc::new(TableSpec::new()))
                .value(),
        );
        if spec.schema_drifted(field_names, field_types) {
            // DDL：旧快照作废，整表丢弃重建
            self.reset(table);
            return;
        }
        if spec.feed(key, values) {
            self.fed.fetch_add(1, Ordering::Relaxed);
        }
        spec.trigger_build_if_full();
    }

    /// 失效（update_binary 部分列更新 / delete_binary）
    pub fn invalidate(&self, table: &str, key: i64) {
        if let Some(spec) = self.tables.get(table)
            && spec.invalidate(key)
        {
            self.fed.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// 全表失效（DDL 已由 schema 漂移兜底；drop table / truncate 用）
    pub fn reset(&self, table: &str) {
        if let Some((_, spec)) = self.tables.remove(table) {
            let n = spec.len();
            self.fed.fetch_sub(n, Ordering::Relaxed);
        }
    }

    /// 收割：rotate 前调用。返回 (预拼 blocks, 剩余 staging 行)。
    /// 调用方负责集合校验：keys(blocks) ∪ keys(staging) 与热区扫描 key 集
    /// 完全相等才可用；否则全部丢弃走原路径。
    pub fn take(&self, table: &str) -> Option<(Vec<PaxBlock>, StagingRows)> {
        let (_, spec) = self.tables.remove(table)?;
        let n = spec.len();
        let out = spec.take_all();
        self.fed.fetch_sub(n, Ordering::Relaxed);
        Some(out)
    }

    /// 诊断：全局净持有行数
    pub fn fed_rows(&self) -> u64 {
        self.fed.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pks_common::entity::FieldType;

    fn schema2() -> (Arc<Vec<String>>, Vec<FieldType>) {
        (
            Arc::new(vec!["a".to_string(), "b".to_string()]),
            vec![FieldType::I64, FieldType::String],
        )
    }

    fn row(key: i64) -> Vec<CompactValue> {
        vec![CompactValue::I64(key), CompactValue::String("x".into())]
    }

    #[test]
    fn feed_take_roundtrip_preserves_all_keys() {
        let sc = SpeculativeColumns::new(1 << 20);
        let (names, types) = schema2();
        for k in 0..100 {
            sc.feed_insert("t", k, row(k), &names, &types);
        }
        let (blocks, staging) = sc.take("t").unwrap();
        let mut keys: Vec<i64> = blocks
            .iter()
            .flat_map(|b| b.keys.iter().copied())
            .chain(staging.iter().map(|(k, _)| *k))
            .collect();
        keys.sort_unstable();
        let expect: Vec<i64> = (0..100).collect();
        assert_eq!(keys, expect);
        assert!(sc.fed_rows() == 0, "收割后净计数应归零");
    }

    #[test]
    fn lww_overwrite_keeps_single_row() {
        let sc = SpeculativeColumns::new(1 << 20);
        let (names, types) = schema2();
        sc.feed_insert("t", 1, row(1), &names, &types);
        sc.feed_insert(
            "t",
            1,
            vec![CompactValue::I64(99), CompactValue::String("y".into())],
            &names,
            &types,
        );
        assert_eq!(sc.fed_rows(), 1, "覆盖不净增");
        let (_, staging) = sc.take("t").unwrap();
        assert_eq!(staging.len(), 1);
        assert_eq!(staging[0].1[0], CompactValue::I64(99));
    }

    #[test]
    fn invalidate_removes_key() {
        let sc = SpeculativeColumns::new(1 << 20);
        let (names, types) = schema2();
        sc.feed_insert("t", 1, row(1), &names, &types);
        sc.invalidate("t", 1);
        assert_eq!(sc.fed_rows(), 0);
        // 表条目仍在但空：take 返回 Some((空, 空))
        let (blocks, staging) = sc.take("t").unwrap();
        assert!(blocks.is_empty());
        assert!(staging.is_empty());
    }

    #[test]
    fn schema_drift_drops_table() {
        let sc = SpeculativeColumns::new(1 << 20);
        let (names, types) = schema2();
        sc.feed_insert("t", 1, row(1), &names, &types);
        // DDL 加列：列数漂移——整表丢弃（含触发行），下批重建
        let names3: Arc<Vec<String>> = Arc::new(vec!["a".into(), "b".into(), "c".into()]);
        let types3 = vec![FieldType::I64, FieldType::String, FieldType::F64];
        let row3 = |k: i64| {
            vec![
                CompactValue::I64(k),
                CompactValue::String("x".into()),
                CompactValue::F64(1.0),
            ]
        };
        sc.feed_insert("t", 2, row3(2), &names3, &types3);
        assert_eq!(sc.fed_rows(), 0, "漂移触发行也丢弃");
        // 重建：新 spec 捕获 3 列 schema，正常喂入
        sc.feed_insert("t", 3, row3(3), &names3, &types3);
        assert_eq!(sc.fed_rows(), 1);
        let (_, staging) = sc.take("t").unwrap();
        let keys: Vec<i64> = staging.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, vec![3]);
    }

    #[test]
    fn max_rows_gate_stops_feeding() {
        let sc = SpeculativeColumns::new(4);
        let (names, types) = schema2();
        for k in 0..100 {
            sc.feed_insert("t", k, row(k), &names, &types);
        }
        assert!(sc.fed_rows() <= 4, "超限后应停喂，实际 {}", sc.fed_rows());
    }
}
