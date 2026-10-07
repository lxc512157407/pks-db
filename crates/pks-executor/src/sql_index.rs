//! SQL 二级索引的惰性内存哈希索引（#3 索引增强版）。
//!
//! 设计要点：
//! - 索引**元数据**权威存储于 `EntityDef.indexes`（`IndexMeta`），随 `schema.json` 持久化。
//! - 本结构仅持有**构建后的内存倒排表**：`index_name -> (composite_key -> Vec<row_key>)`。
//!   composite_key 为各键列（或表达式求值结果）的规范化拼接，支持单列 / 多列 / 表达式键。
//! - **惰性构建**：首次命中某索引查询时，从 `storage.scan` 全表构建，之后复用。
//! - **增量维护（Phase 2，2026-10-06）**：自动提交写路径逐行记账（三态 Insert/
//!   Delete/Update 账目含旧行值+新行值），下次查询前在 [`SqlIndexStore::ensure_cache_current`]
//!   重放进缓存——替代「写即失效全表重建」。显式事务（OCC 缓冲）与写失败路径仍走
//!   mark_dirty 兜底（宁重建不用半账）；epoch 栅栏（Phase 1）继续做正确性防线。
//! - **写即失效（兜底路径）**：无法逐行得知新值的写调用 [`SqlIndexStore::mark_dirty`]，
//!   下次查询重新惰性构建（回退全扫语义）。
//! - **部分索引**：`predicate` 不满足的行不入索引（构建 / 写路径均校验）。
//! - **INCLUDE / index-only**：元数据持久化并随索引维护；覆盖列值（`key 列 + INCLUDE 列`）
//!   同时落进内存缓存旁路。**请求投影（及 ORDER BY 列）⊆ 覆盖列时**，`probe_projected`
//!   直接从缓存合成 `Row`，完全绕开 `storage.get` 冷区拼行（治最差 #3、缓解 #1），
//!   与 `fetch_rows` 直接返回 probe 结果的既有契约一致，不动扫描内核。
//! - **UNIQUE**：[`SqlIndexStore::unique_violation_existing`]（建索引预检）与
//!   [`SqlIndexStore::enforce_unique`]（写路径强制，Phase 2 起优先走缓存键桶点查，
//!   回退全表扫）保证唯一约束。
//! - **安全回退**：任何无法可靠命中的情况一律返回 `None`，调用方回退到全表扫描，保证正确性。
//!
//! # 与相邻索引机制的边界（不收编判定，2026-10-06 固化）
//! - **持久化（plan ③ 落地 2026-10-06；plan61 P0.1 权威化 2026-10-07）**：重启重建 = 一次全表扫
//!   的成本，对大表是真实痛点。落盘目录 `PKS_INDEX_CACHE_DIR`（默认关，零行为变更）：
//!   内存倒排表（含 index-only 覆盖列旁路）快照落盘，版本键 = `PaxBackend::table_seq`
//!   （PAX 头写代际，跨重启持久）。加载三重校验（magic/版本 ∧ 身份(table) ∧ FNV 校验和 ∧
//!   seq 匹配）——任一不过 ⇒ 删文件 ⇒ 重建，**永不读陈旧快照**（mirror plan56 大 ZSet
//!   物化表范式）。**权威化（plan61 P0.1）**：快照之后、崩溃之前的写不再触发全表重建——
//!   加载后按 `PaxBackend::index_recovery_keys`（pax.wal ∪ pax.wal.old ∪ bitcask 热区
//!   的该表行键，与 backend 自身恢复面对齐）逐键 `storage.get` 点查对账
//!   （[`Self::correct_loaded_cache_from_recovery`]，remove-then-add 幂等），键数超帽
//!   回退全扫重建。写过的表重启 = 快照加载 + 有界对账，不再是全表扫。未开目录 /
//!   storage 非 PaxBackend（如分布式 ShardBackend）⇒ 优雅降级不落盘。
//! - **AltIndex/GSI 不收敛**：dedup 域（写面入闸）与分布式全局 Secondary（plan41）
//!   与本结构服务不同查询面（AltIndexLookup 协议 op / GSI select 路径），键空间
//!   与生命周期各异（GSI 有 gsi_record_ptr 48 位编码契约）；强收敛 = 三方共用
//!   键语义，任一方改动殃及全部——待出现真实重复维护成本再立项。
//! - **ORDER BY 消费有序性已做（1bb23c43：apply_sorting 已序短路，详见 plan60 §9.3.5）**：`sorted` 面已按全序排布，
//!   但 SELECT 的 ORDER BY 在 router/DataFusion 层（需要对 sort 键 = 索引前缀的
//!   查询改走 executor + 跳过排序算子），收益场景窄（小表 Dsqp 路径本就内存排序），
//!   大表排序在 DataFusion。触发条件：出现「索引前缀序 = 输出序」的实测热点再立项。

use crate::entity::{IndexKeyPart, IndexMeta};
use crate::error::PksResult;
use crate::sql_index_expr::{eval_key, eval_predicate, ColumnResolver};
use crate::storage::pks_backend::utils::filter::filter_rows;
use crate::storage::pks_backend::{Row, StorageBackend};
use dashmap::DashMap;
use pks_common::value::CompactValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;

/// 复合键各部分的拼接分隔符（U+001F UNIT SEPARATOR，不会出现在合法列值文本中）。
const KEY_SEP: char = '\u{1f}';

/// SQL 二级索引的内存倒排表存储（实例级隔离：每个 PksDb 各自的执行器持有一份）。
#[derive(Default)]
pub struct SqlIndexStore {
    /// table -> 内存倒排表（含脏标记）。
    caches: DashMap<String, TableIndexCache>,
    /// table -> 失效纪元（单调递增）。写路径 bump；缓存条目携带构建时的纪元，
    /// 使用前比对——关闭「build 全表扫描期间并发写、随后 insert 覆盖脏信号」的
    /// 竞态窗口（仅 `caches.remove` 不够：remove 与并发 build 的 insert 竞序时，
    /// 不含该写的陈旧缓存会被装入并标记 valid）。陈旧缓存最多被弃用重建，
    /// 绝不带病服役（写丢失比中毒安全）。
    epochs: DashMap<String, Arc<AtomicU64>>,
    /// table -> 增量维护写账本（Phase 2，2026-10-06）：自动提交写路径把
    /// (行键, 新行值/None=删) 记入账本而非直接 bump 纪元；下一次 probe 时
    /// 「按当前纪元重放账本」兑现增量——替代「写即失效全表重建」。
    ///
    /// 正确性不变式（与 epoch 栅栏一体）：
    /// - probe 用缓存前校验 `cache.epoch == current_epoch`；不等即重建（全量）。
    /// - 增量兑现完成后，缓存纪元推进到兑现时刻，等价于「账本并入缓存」。
    /// - 兑现发现纪元与预期不符（并发重建/失效交错）→ 丢弃增量，全量重建兜底。
    /// - 账本无界的兜底：超过 [`LEDGER_HARD_CAP`]（防泄漏）或无法逐行得知
    ///   新值的路径（显式事务 COMMIT 批量刷盘），仍走 mark_dirty（失效重建）。
    ledgers: DashMap<String, Vec<LedgerEntry>>,
    /// table -> 落盘去抖债务计数（plan61 P0.1 C2 根治，2026-10-07）：每次账本
    /// 兑现不再无条件全量重写快照（serde_json 全量 = 19.5MB/次，实测 270ms/写），
    /// 攒 [`PERSIST_DEBT_HARD_CAP`] 次兑现才写一次。正确性论证：热区写不动
    /// `table_seq`（仅 pax flush +1），seq 门本就挡不住热区写——陈旧净由
    /// `correct_loaded_cache_from_recovery` 兜住（recovery keys 含 bitcask 热区，
    /// 对账幂等 remove-then-add）。去抖最坏效果 = 重启时多对账几笔写，无正确性
    /// 损失；debt 超帽强制全量写（防无限增长），回到现状一次付清。
    persist_debts: DashMap<String, u32>,
}

/// 单条增量写账（自动提交路径）。三态：
/// - `Insert`：新行落盘（缓存加键）；
/// - `Delete`：行被删（缓存按旧行值摘键）；
/// - `Update`：行改写（先按旧行值摘键，再按新行值加键）。
/// 摘旧键必须靠旧行值精确重算——调用方（delete/update 主路径）都持有旧行。
struct LedgerEntry {
    row_key: i64,
    old_values: Option<HashMap<String, Value>>,
    new_values: Option<HashMap<String, Value>>,
}

/// 重放一条账目进缓存（哈希面 + 有序面 + row_count 同步维护）。
/// 返回 row_count 增量（Insert +1 / Delete -1 / Update 0）。
/// 部分索引谓词不满足 / 键 NULL / 不可序化的行不入面（与 build 同口径）。
fn apply_ledger_entry(
    cache: &mut TableIndexCache,
    entity: &crate::entity::EntityDef,
    entry: &LedgerEntry,
) -> i64 {
    let mut delta = 0i64;
    for idx in entity.indexes.values() {
        // 旧键摘除（Delete/Update）：按旧行值重算键后从两面移除 row_key。
        if let Some(old_vals) = entry.old_values.as_ref() {
            let r_old: &ColumnResolver<'_> = &|c: &str| old_vals.get(c).cloned();
            if let Some(old_key) = eval_entry_key(idx, r_old) {
                remove_row_from_maps(cache, &idx.name, &old_key, entry.row_key);
                if let Some(ord) = ord_key_of(idx, r_old) {
                    remove_row_from_sorted(cache, &idx.name, &ord, entry.row_key);
                }
            }
        }
        // 新键加入（Insert/Update）。
        if let Some(new_vals) = entry.new_values.as_ref() {
            let r_new: &ColumnResolver<'_> = &|c: &str| new_vals.get(c).cloned();
            if let Some(new_key) = eval_entry_key(idx, r_new) {
                cache
                    .maps
                    .entry(idx.name.clone())
                    .or_default()
                    .entry(new_key)
                    .or_default()
                    .push(entry.row_key);
                if let Some(ord) = ord_key_of(idx, r_new) {
                    cache
                        .sorted
                        .entry(idx.name.clone())
                        .or_default()
                        .entry(ord)
                        .or_default()
                        .push(entry.row_key);
                }
            }
        }
    }
    // 覆盖索引列值同步（index-only 合成用）：与 maps/sorted 同源维护。
    sync_included(
        &mut cache.included,
        entity,
        entry.row_key,
        entry.new_values.as_ref(),
        entry.old_values.as_ref(),
    );
    match (entry.old_values.is_some(), entry.new_values.is_some()) {
        (false, true) => delta += 1,  // Insert
        (true, false) => delta -= 1,  // Delete
        _ => {}
    }
    delta
}

/// 增量账本兑现时同步覆盖索引列值（index-only 合成用）：Delete/Update 摘旧、
/// Insert/Update 加新，与 `maps`/`sorted` 同源维护，保证覆盖列值不陈旧。
fn sync_included(
    included: &mut HashMap<String, HashMap<i64, HashMap<String, Value>>>,
    entity: &crate::entity::EntityDef,
    row_key: i64,
    new_values: Option<&HashMap<String, Value>>,
    old_values: Option<&HashMap<String, Value>>,
) {
    if old_values.is_some() {
        for idx in entity.indexes.values() {
            if let Some(inc) = included.get_mut(&idx.name) {
                inc.remove(&row_key);
            }
        }
    }
    if let Some(new) = new_values {
        for idx in entity.indexes.values() {
            let covered: Vec<String> = idx
                .plain_key_columns()
                .iter()
                .map(|c| c.to_string())
                .chain(idx.include.iter().cloned())
                .collect();
            let mut cv = HashMap::with_capacity(covered.len());
            for c in &covered {
                cv.insert(c.clone(), new.get(c).cloned().unwrap_or(Value::Null));
            }
            included.entry(idx.name.clone()).or_default().insert(row_key, cv);
        }
    }
}

/// 账目重放的键求值（含部分索引谓词校验，与 build 同口径）。
fn eval_entry_key(meta: &IndexMeta, resolve: &ColumnResolver<'_>) -> Option<String> {
    if let Some(pred) = &meta.predicate {
        if !eval_predicate(pred, resolve) {
            return None;
        }
    }
    let mut parts: Vec<String> = Vec::with_capacity(meta.keys.len());
    for kp in &meta.keys {
        match kp {
            IndexKeyPart::Column(c) => {
                let v = resolve(c)?;
                if v.is_null() {
                    return None;
                }
                parts.push(v.to_string());
            }
            IndexKeyPart::Expression(expr) => {
                let v = eval_key(expr, resolve)?;
                if v.is_null() {
                    return None;
                }
                parts.push(v.to_string());
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join(&KEY_SEP.to_string()))
}

/// 从哈希面某复合键桶中移除行键（桶空则删桶）。
fn remove_row_from_maps(cache: &mut TableIndexCache, idx_name: &str, key: &str, row_key: i64) {
    if let Some(map) = cache.maps.get_mut(idx_name) {
        if let Some(bucket) = map.get_mut(key) {
            bucket.retain(|k| *k != row_key);
            if bucket.is_empty() {
                map.remove(key);
            }
        }
    }
}

/// 从有序面某有序键桶中移除行键（桶空则删桶）。
fn remove_row_from_sorted(
    cache: &mut TableIndexCache,
    idx_name: &str,
    key: &OrdKeyTuple,
    row_key: i64,
) {
    if let Some(sorted) = cache.sorted.get_mut(idx_name) {
        if let Some(bucket) = sorted.get_mut(key) {
            bucket.retain(|k| *k != row_key);
            if bucket.is_empty() {
                sorted.remove(key);
            }
        }
    }
}

/// 增量账本单表硬上限：超过即放弃增量（转失效重建），防长尾写把账本养大。
const LEDGER_HARD_CAP: usize = 10_000;

/// 落盘去抖帽：账本兑现次数攒到此数即强制全量重写快照（止损：重启对账量
/// 与 debt 成正比，8192 笔上限对齐 CORRECTION_RECONCILE_CAP——去抖攒下的
/// 债务恰能被对账帽内的点查消化，两级阈值同量纲）。
const PERSIST_DEBT_HARD_CAP: u32 = 8_192;

/// 单表的内存倒排表。
#[derive(Default)]
struct TableIndexCache {
    /// 是否已从 storage 构建（false = 脏，下次查询重建）。
    valid: bool,
    /// 构建时的失效纪元（epoch 栅栏）：使用前与 store 当前纪元比对，不匹配即陈旧。
    epoch: u64,
    /// 构建时全表行数（范围路径 cost gate 的分母）。
    row_count: usize,
    /// index_name -> (composite_key_string -> row keys)
    maps: HashMap<String, HashMap<String, Vec<i64>>>,
    /// 🔴 有序索引面（Phase 1 有序化，2026-10-05）：index_name -> 有序复合键 BTreeMap。
    /// 与 `maps` 同源同数据，但键为**类型感知全序复合键**（数值按数值序、字符串按
    /// 字典序、布尔次之、NULL 最前），使「前缀等值 + 末列范围」（最左前缀语义，
    /// `status=1 AND ts BETWEEN a AND b`）能走 BTreeMap 范围切分而非全键枚举。
    sorted: HashMap<String, std::collections::BTreeMap<OrdKeyTuple, Vec<i64>>>,
    /// 🔴 覆盖索引列值旁路（index-only，2026-10-06 打通）：index_name -> 行键 ->
    /// 列名 -> 值。仅存「键列 + INCLUDE 列」的覆盖列值；命中覆盖索引且请求投影
    /// ⊆ 覆盖列时，直接用本表合成 `Row`，完全绕开 `storage.get` 冷区拼行
    /// （治最差 #3、缓解 #1）。与 `maps`/`sorted` 同源、随 build / 增量账本同步维护。
    included: HashMap<String, HashMap<i64, HashMap<String, Value>>>,
}

/// 复合键的单列有序键分量：类型感知全序（跨类型可比较，保证 BTreeMap 全序成立）。
///
/// 序：NULL < 布尔 < 数值 < 字符串（同类型按自然序；数值统一 f64 排序——
/// 既有索引键语义为值文本，此处仅供范围切分用，与 `maps` 的哈希面互不影响）。
#[derive(Clone, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
enum OrdKeyPart {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

impl OrdKeyPart {
    /// 从 JSON 值构造有序键分量（数组/对象返回 None——不参与有序索引，行跳过）。
    fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::Null => Some(OrdKeyPart::Null),
            Value::Bool(b) => Some(OrdKeyPart::Bool(*b)),
            Value::Number(n) => n.as_f64().map(OrdKeyPart::Num),
            Value::String(s) => Some(OrdKeyPart::Str(s.clone())),
            _ => None,
        }
    }
}

/// 全序包装：PartialOrd 的 NaN 边界兜底（NaN 视作最小，与 NULL 之间——
/// 实践中 NaN 不入索引，防御性处理避免 BTreeMap panic）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct OrdKeyTuple(Vec<OrdKeyPart>);

impl Eq for OrdKeyTuple {}

impl Ord for OrdKeyTuple {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let mut a = self.0.iter();
        let mut b = other.0.iter();
        loop {
            match (a.next(), b.next()) {
                (None, None) => return std::cmp::Ordering::Equal,
                (None, Some(_)) => return std::cmp::Ordering::Less,
                (Some(_), None) => return std::cmp::Ordering::Greater,
                (Some(x), Some(y)) => {
                    let ord = ord_part(x, y);
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }
}

impl PartialOrd for OrdKeyTuple {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 单分量全序比较（NaN 归一化为 Null 档，避免 partial_cmp 的 None panic）。
fn ord_part(a: &OrdKeyPart, b: &OrdKeyPart) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (OrdKeyPart::Null, OrdKeyPart::Null) => Ordering::Equal,
        (OrdKeyPart::Null, _) => Ordering::Less,
        (_, OrdKeyPart::Null) => Ordering::Greater,
        (OrdKeyPart::Bool(x), OrdKeyPart::Bool(y)) => x.cmp(y),
        (OrdKeyPart::Bool(_), OrdKeyPart::Num(_) | OrdKeyPart::Str(_)) => Ordering::Less,
        (OrdKeyPart::Num(_) | OrdKeyPart::Str(_), OrdKeyPart::Bool(_)) => Ordering::Greater,
        (OrdKeyPart::Num(x), OrdKeyPart::Num(y)) => {
            x.partial_cmp(y).unwrap_or_else(|| Ordering::Equal)
        }
        (OrdKeyPart::Num(_), OrdKeyPart::Str(_)) => Ordering::Less,
        (OrdKeyPart::Str(_), OrdKeyPart::Num(_)) => Ordering::Greater,
        (OrdKeyPart::Str(x), OrdKeyPart::Str(y)) => x.cmp(y),
    }
}

impl SqlIndexStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 标记某表索引缓存失效（任意写后调用）。下次查询重新惰性构建。
    ///
    /// 先 bump 纪元再 remove：纪元是正确性栅栏（并发 build 扫描期间发生的写
    /// 由此被察觉），remove 只是省内存的优化——两者顺序不可颠倒（先 remove 后
    /// bump 会留出「新缓存装入但纪元未变」的窗口）。
    pub fn mark_dirty(&self, table: &str) {
        self.bump_epoch(table);
        self.caches.remove(table);
        self.ledgers.remove(table);
        self.persist_debts.remove(table);
        // 落盘缓存随内存缓存一并失效（best-effort，避免陈旧文件被 restart 误载）。
        remove_persisted_cache(table);
    }

    /// 移除某表的索引缓存（DROP INDEX 后调用）。同样先 bump 纪元（对「DDL 与
    /// 并发 build 竞争」的防御与 mark_dirty 同理）。
    pub fn drop_table(&self, table: &str) {
        self.bump_epoch(table);
        self.caches.remove(table);
        self.ledgers.remove(table);
        self.persist_debts.remove(table);
        remove_persisted_cache(table);
    }

    /// 增量维护入口（Phase 2，自动提交写路径）：记录一条三态账目（Insert=
    /// 仅 new；Delete=仅 old；Update=old+new），**不**触发失效。下一次 probe
    /// 时经 [`Self::ensure_cache_current`] 重放进缓存。
    ///
    /// 调用前提：该写**已成功落盘**（先 persist 后记账——失败路径不得记账）。
    /// 摘旧键依赖旧行值（Update/Delete 必须传，否则增量不准——宁可让调用方
    /// 不记账 + mark_dirty 兜底）。
    /// 超过 [`LEDGER_HARD_CAP`] 时放弃增量（mark_dirty 转失效重建，防泄漏）。
    pub fn record_write(
        &self,
        table: &str,
        entity: &crate::entity::EntityDef,
        row_key: i64,
        old_values: Option<&HashMap<String, Value>>,
        new_values: Option<&HashMap<String, Value>>,
    ) {
        // 无索引的表记账无意义（无缓存可兑现），直接短路。
        if entity.indexes.is_empty() {
            return;
        }
        // 盘上加载的缓存不再触发全量重建（plan61 P0.1 权威化，2026-10-07）：
        // 快照与当前存储态之间的差由加载侧 WAL/热区对账修正闭环
        // （correct_loaded_cache_from_recovery），本进程内新写照常走增量账本，
        // 下次 probe 兑现——热路径零改动。
        let mut ledger = self.ledgers.entry(table.to_string()).or_default();
        if ledger.len() >= LEDGER_HARD_CAP {
            drop(ledger);
            self.mark_dirty(table);
            return;
        }
        ledger.push(LedgerEntry {
            row_key,
            old_values: old_values.cloned(),
            new_values: new_values.cloned(),
        });
    }

    /// probe 前置：确保缓存「已构建且反映全部已记账写」，返回缓存是否就绪。
    /// true 时调用方可直接 `self.caches.get(table)` 取用（就绪窗口内纪元不变）。
    /// 三种情形：
    /// 1. 无缓存 / 纪元不符 → 全量 build（既有栅栏语义）；
    /// 2. 缓存新鲜但有未兑现账本 → 重放账本进缓存（增量维护），随后清账；
    /// 3. 缓存新鲜且账本空 → 直接用。
    ///
    /// 重放是纯缓存侧变更（不碰 storage），与 mark_dirty 的交错安全：
    /// - 兑现期间 mark_dirty：纪元前进 + remove 等待写锁，重放结果要么整体
    ///   生效前被移除、要么下次 probe 判 `epoch != cur` 走全量重建——不会
    ///   用到半新半旧缓存（重放在单一 get_mut 写锁内原子完成）；
    /// - 兑现期间新写记账：take 已取走旧账本，新写进新 Vec，下次 probe 再兑现；
    /// - 重放前二次校验纪元：已前进则整体放弃（正确性优先）。
    fn ensure_cache_current(
        &self,
        table: &str,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
    ) -> PksResult<bool> {
        if entity.indexes.is_empty() {
            return Ok(false);
        }
        let cur = self.current_epoch(table);
        let need_full_build = match self.caches.get(table) {
            Some(c) => !c.valid || c.epoch != cur,
            None => true,
        };
        if need_full_build {
            // 落盘缓存加载（restart 后首查，且内存无缓存）：序列号对齐则免全表扫，
            // 随后按恢复键集（pax.wal ∪ pax.wal.old ∪ bitcask 热区）点查对账，
            // 把「快照之后、崩溃之前」的写补进缓存（plan61 P0.1 权威化）。
            let loaded = if self.caches.get(table).is_none() {
                // CAP 前置（plan61 P0.1 性能修正）：恢复键集超帽时直接放弃加载分支
                // 走 build——否则先付 19.5MB 级反序列化再被对账弃用，白亏一次加载
                // （bench 实测 884ms vs 544ms 的差额即此）。
                let recovery_within_cap = storage
                    .as_any()
                    .downcast_ref::<pks_storage::pax_backend::PaxBackend>()
                    .and_then(|b| b.index_recovery_keys(table).ok())
                    .is_none_or(|keys| keys.len() <= CORRECTION_RECONCILE_CAP);
                if !recovery_within_cap {
                    None
                } else {
                    resolve_storage_seq(storage, table)
                        .and_then(|seq| load_persisted_cache(table, seq))
                        .map(|mut c| {
                            // 增量层重放（plan61 P0.1）：快照 + .idxdelta 尾巴，
                            // 坏行截断（撕裂纪律）；重放后照走对账闭环兜正确性。
                            if let Some(dir) = idx_cache_dir() {
                                replay_delta_into(&dir, table, &mut c, entity);
                            }
                            c
                        })
                        .and_then(|c| correct_loaded_cache_from_recovery(c, table, storage, entity))
                }
            } else {
                None
            };
            if let Some((loaded, corrected)) = loaded {
                self.caches.insert(table.to_string(), loaded);
                // 对账已收敛盘上快照与本进程视图 ⇒ 去抖债务清零起点。
                self.persist_debts.insert(table.to_string(), 0);
                // 对账动过键 ⇒ 快照自愈落盘（下次重启免对账；best-effort，失败仅损失下次对账）
                if corrected
                    && let Some(seq) = resolve_storage_seq(storage, table)
                    && let Some(c) = self.caches.get(table)
                {
                    persist_cache(table, &c, seq);
                }
            } else {
                // 无可用盘缓存（未开落盘 / 加载失败 / 版本错配 / 对账超帽）⇒ 全量 build。
                // 注意：内存陈旧缓存（epoch 不符）也走此分支 —— 必须重建，绝不沿用陈旧缓存。
                self.build(table, storage, entity)?;
                // build 后仍不新鲜 = 构建期间有并发写被栅栏弃装 → 调用方回退全扫。
                if !self.cache_fresh_at(table, cur) {
                    return Ok(false);
                }
            }
        }
        // 账本兑现：take 取走账本，逐条重放进缓存。
        let ledger = match self.ledgers.get_mut(table) {
            Some(mut l) if !l.is_empty() => std::mem::take(&mut *l),
            _ => return Ok(self.cache_fresh_at(table, cur)),
        };
        if self.current_epoch(table) != cur {
            // 兑现前纪元已前进（并发失效）：放弃增量。账本无需放回——
            // mark_dirty 已清账且缓存将全量重建。
            return Ok(false);
        }
        let replayed = {
            let Some(mut cache) = self.caches.get_mut(table) else {
                return Ok(false);
            };
            if !(cache.valid && cache.epoch == cur) {
                false
            } else {
                let mut row_count_delta: i64 = 0;
                for entry in &ledger {
                    row_count_delta += apply_ledger_entry(&mut cache, entity, entry);
                }
                if row_count_delta != 0 {
                    cache.row_count =
                        (cache.row_count as i64 + row_count_delta).max(0) as usize;
                }
                true
            }
        };
        if !replayed {
            return Ok(false); // 缓存在 take 与 get_mut 之间被并发移除 → 回退全扫
        }
        let fresh = self.cache_fresh_at(table, cur);
        // 增量持久化（plan61 P0.1 剩余半步，2026-10-08）：账本兑现后 delta
        // 追加（O(本轮条目)），替代每次全量快照重写（O(全表)，270-415ms 的
        // 结构性成本）。delta 条数超帽 ⇒ 一次全量快照收敛 + 清 delta（摊还）。
        // 正确性由加载侧 recovery 对账闭环兜住——delta 丢失最坏多补几键。
        if fresh {
            let already_compacted = if let Some(dir) = idx_cache_dir() {
                append_delta(&dir, table, &ledger);
                delta_len(&dir, table) >= DELTA_COMPACT_CAP
            } else {
                false
            };
            if already_compacted
                && let Some(seq) = resolve_storage_seq(storage, table)
                && let Some(c) = self.caches.get(table)
            {
                if let Some(dir) = idx_cache_dir() {
                    persist_snapshot_compact(&dir, table, &c, seq);
                }
            }
        }
        Ok(fresh)
    }

    /// 缓存是否「已装机且纪元等于 `cur`」（栅栏弃装 / 并发失效时为 false）。
    fn cache_fresh_at(&self, table: &str, cur: u64) -> bool {
        match self.caches.get(table) {
            Some(c) => c.valid && c.epoch == cur,
            None => false,
        }
    }

    /// 推进某表失效纪元（写路径失效信号）。
    fn bump_epoch(&self, table: &str) -> u64 {
        self.epochs
            .entry(table.to_string())
            .or_insert_with(|| Arc::new(AtomicU64::new(0)))
            .fetch_add(1, AtomicOrdering::SeqCst)
            + 1
    }

    /// 读取某表当前失效纪元（无记录视为 0）。
    fn current_epoch(&self, table: &str) -> u64 {
        self.epochs
            .get(table)
            .map(|e| e.load(AtomicOrdering::SeqCst))
            .unwrap_or(0)
    }

    /// 计算某行在给定索引下的复合键字符串；任一键列 NULL / 不可求值则返回 `None`
    /// （该行不入索引；对 UNIQUE 而言 NULL 不计重复，符合 SQL 语义）。
    fn compute_key(&self, meta: &IndexMeta, resolve: &ColumnResolver<'_>) -> Option<String> {
        let mut parts: Vec<String> = Vec::with_capacity(meta.keys.len());
        for kp in &meta.keys {
            match kp {
                IndexKeyPart::Column(c) => {
                    let v = resolve(c)?;
                    if v.is_null() {
                        return None;
                    }
                    parts.push(v.to_string());
                }
                IndexKeyPart::Expression(expr) => {
                    let v = eval_key(expr, resolve)?;
                    if v.is_null() {
                        return None;
                    }
                    parts.push(v.to_string());
                }
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some(parts.join(&KEY_SEP.to_string()))
    }

    /// 从存储全表扫描构建某表所有 SQL 索引的倒排表（惰性）。
    fn build(
        &self,
        table: &str,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
    ) -> PksResult<()> {
        if entity.indexes.is_empty() {
            return Ok(());
        }
        let epoch_before = self.current_epoch(table);
        let rows: Vec<Row> = storage.scan(table)?;
        let mut cache = TableIndexCache {
            row_count: rows.len(),
            ..Default::default()
        };
        let mut included: HashMap<String, HashMap<i64, HashMap<String, Value>>> = HashMap::new();
        for idx in entity.indexes.values() {
            let covered_cols: Vec<String> = idx
                .plain_key_columns()
                .iter()
                .map(|c| c.to_string())
                .chain(idx.include.iter().cloned())
                .collect();
            let mut map: HashMap<String, Vec<i64>> = HashMap::new();
            let mut sorted: std::collections::BTreeMap<OrdKeyTuple, Vec<i64>> =
                std::collections::BTreeMap::new();
            let mut inc: HashMap<i64, HashMap<String, Value>> = HashMap::new();
            for row in &rows {
                // 部分索引：谓词不满足则跳过。
                if let Some(pred) = &idx.predicate {
                    let r: &ColumnResolver<'_> = &|c: &str| row_json(row, c);
                    if !eval_predicate(pred, r) {
                        continue;
                    }
                }
                let r: &ColumnResolver<'_> = &|c: &str| row_json(row, c);
                let Some(key) = self.compute_key(idx, r) else {
                    continue;
                };
                map.entry(key).or_default().push(row.key);
                // 有序面：各键列原值 → OrdKeyTuple（数组/对象/求值失败不入有序面，
                // 范围路径跳过这些行——它们经 filter_rows 二次过滤兜底保证正确性）。
                if let Some(ord_key) = ord_key_of(idx, r) {
                    sorted.entry(ord_key).or_default().push(row.key);
                }
                // 覆盖索引列值（key 列 + INCLUDE 列）：index-only 直接从缓存合成 Row 用。
                let mut cv = HashMap::with_capacity(covered_cols.len());
                for c in &covered_cols {
                    cv.insert(c.clone(), row_json(row, c).unwrap_or(Value::Null));
                }
                inc.insert(row.key, cv);
            }
            cache.maps.insert(idx.name.clone(), map);
            cache.sorted.insert(idx.name.clone(), sorted);
            included.insert(idx.name.clone(), inc);
        }
        cache.included = included;
        // 纪元栅栏：扫描期间若有写（bump 纪元），本次构建结果不可信——弃装，
        // 本次 probe 回退全扫（正确性优先），下次查询重新构建。
        let epoch_after = self.current_epoch(table);
        if epoch_after != epoch_before {
            return Ok(());
        }
        cache.valid = true;
        cache.epoch = epoch_after;
        self.caches.insert(table.to_string(), cache);
        // 落盘新鲜快照（restart 免全表扫）；未开落盘 / seq 不可解析 ⇒ 静默跳过。
        // 全量 build 产出的快照已包含此前全部写 ⇒ debt 清零。
        if let Some(seq) = resolve_storage_seq(storage, table) {
            if let Some(c) = self.caches.get(table) {
                persist_cache(table, &c, seq);
            }
        }
        self.persist_debts.insert(table.to_string(), 0);
        Ok(())
    }

    /// 在 SELECT 路径中探测 SQL 索引命中。
    ///
    /// 仅当存在「全部键列为普通列、且均出现在等值 filters 中」的索引时才尝试点查；
    /// 表达式键索引需查询侧显式出现同表达式（planner 职责，见 pushdown 任务），此处不强行命中。
    /// 返回命中的行（经 `filter_rows` 二次过滤）；无命中 / 无索引 / 不可靠时返回 `None` 回退全扫。
    /// 查询路径入口（Router / 部分调用方）：等价于 `probe_projected(.., None)`，
    /// 不做覆盖索引 index-only 合成（返回全行，与既有语义一致）。
    pub fn probe(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
    ) -> PksResult<Option<Vec<Row>>> {
        self.probe_projected(table, filters, storage, entity, None)
    }

    /// 查询路径入口（executor 直连）：命中覆盖索引且 `required`（投影列 ∪ ORDER BY 列）
    /// ⊆ 覆盖列时，直接从内存索引合成 `Row`，绕开 `storage.get` 冷区拼行（index-only）。
    /// `required = None` 退化为原语义（回存储取全行）。
    pub fn probe_projected(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
        required: Option<&HashSet<String>>,
    ) -> PksResult<Option<Vec<Row>>> {
        if filters.is_empty() || entity.indexes.is_empty() {
            return Ok(None);
        }
        // 🔴 范围下推路径（Phase 1 有序化，2026-10-05）：「前缀列全部等值/IN +
        // 下一列范围（$gt/$gte/$lt/$lte 任意组合）」——经典复合索引最左前缀语义
        //（`status=1 AND ts BETWEEN a AND b` 不再全表扫）。命中走 BTreeMap 范围
        // 切分；不满足形态回退下方哈希等值路径（语义不变）。
        if let Some(rows) = self.probe_range(table, filters, storage, entity, required)? {
            return Ok(Some(rows));
        }
    // 选一个可用的普通列索引：其全部键列都作为「等值字面量」或「$in/$nin 列表」出现在
    // filters 中。单列 / 多列索引均支持等值、`$in`、`$nin` 下推；多列索引通过候选集笛卡尔积
    // 组合复合键（#48 质量深化补完）。
    let usable = entity.indexes.values().find(|idx| {
        if idx.has_expression_key() {
            return false;
        }
        let cols = idx.plain_key_columns();
        !cols.is_empty()
            && cols.iter().all(|c| {
                let v = match filters.get(*c) {
                    Some(v) => v,
                    None => return false,
                };
                // 单列 / 多列索引均支持等值、`$in`、`$nin` 下推：
                // 多列索引此前仅等值（#48 质量深化补完——笛卡尔积组合候选键）。
                is_equality_literal(v) || is_in_list(v) || is_nin_list(v)
            })
    });
        let idx = match usable {
            Some(i) => i,
            None => return Ok(None),
        };

        // 缓存可用性 = 已构建 且 纪元未前进（增量账本在此兑现，Phase 2）。
        if !self.ensure_cache_current(table, storage, entity)? {
            return Ok(None);
        }
        let Some(cache) = self.caches.get(table) else {
            return Ok(None);
        };
        let cols = idx.plain_key_columns();

        // 组装各键列的候选值集合：等值字面量 → 单值；`$in` → 列表；`$nin` → 「索引该列
        // 全部去重值 − 排除集」。单列与多列索引统一经笛卡尔积组合为复合键候选：
        // 单列退化为原「并集 / 全键−排除集」语义；多列则取各列候选的笛卡尔积（#48 质量深化）。
        let mut col_candidate_sets: Vec<Vec<String>> = Vec::with_capacity(cols.len());
        for c in &cols {
            let v = filters.get(*c).expect("usable 已保证每列均出现在 filters 中");
            let set = if is_equality_literal(v) {
                vec![v.to_string()]
            } else if let Value::Object(o) = v {
                if let Some(arr) = o.get("$in").and_then(|a| a.as_array()) {
                    if arr.is_empty() {
                        Vec::new() // $in 空列表 → 无候选，整体必为空
                    } else {
                        arr.iter().map(|x| x.to_string()).collect()
                    }
                } else if let Some(arr) = o.get("$nin").and_then(|a| a.as_array()) {
                    // $nin：取该列在索引中的去重值域，剔除排除项。
                    let col_pos = cols.iter().position(|x| x == c).unwrap_or(0);
                    let domain = distinct_column_values(&cache, &idx.name, col_pos);
                    let excl: HashSet<String> = arr.iter().map(|x| x.to_string()).collect();
                    domain.into_iter().filter(|s| !excl.contains(s)).collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            col_candidate_sets.push(set);
        }
        // 笛卡尔积 → 复合键候选（单列即单键）。空候选集（如 $in 空 / $nin 排除全部）→ 无命中。
        let candidates = cartesian_keys(&col_candidate_sets, KEY_SEP);
        if candidates.is_empty() {
            return Ok(None);
        }

        // 收集命中行键（按存储行 key 去重，避免 $in 多值命中同一行重复）。
        let mut seen: HashSet<i64> = HashSet::new();
        let mut hit_keys: Vec<i64> = Vec::new();
        for cand in &candidates {
            if let Some(keys) = cache.maps.get(&idx.name).and_then(|m| m.get(cand)) {
                for k in keys {
                    if seen.insert(*k) {
                        hit_keys.push(*k);
                    }
                }
            }
        }
        if hit_keys.is_empty() {
            return Ok(None);
        }
        // 🔴 index-only 覆盖索引：请求列 ⊆ 覆盖列时直接从内存索引合成，绕开 storage.get 冷区拼行。
        if let Some(req_cols) = required {
            if index_covers(idx, req_cols) {
                if let Some(rows) = synthesize_rows(&*cache, &idx.name, &hit_keys, req_cols) {
                    let filtered = filter_rows(rows, filters);
                    if filtered.is_empty() {
                        return Ok(None);
                    }
                    return Ok(Some(filtered));
                }
            }
        }
        // 回退：从存储拼行（既有语义）。
        let mut hit_rows: Vec<Row> = Vec::with_capacity(hit_keys.len());
        for k in &hit_keys {
            if let Ok(Some(arc_row)) = storage.get(table, *k) {
                hit_rows.push((*arc_row).clone());
            }
        }
        if hit_rows.is_empty() {
            return Ok(None);
        }
        // 经 filter_rows 二次过滤（含 $in/$nin/范围 等运算符对象），保证结果精确。
        let filtered = filter_rows(hit_rows, filters);
        if filtered.is_empty() {
            Ok(None)
        } else {
            Ok(Some(filtered))
        }
    }

    /// 有序范围探测（Phase 1 有序化）：「等值/IN 前缀连续列 + 紧邻下一列范围」
    /// 的最左前缀查询走 `sorted` BTreeMap 范围切分（`status=1 AND ts BETWEEN a AND b`
    /// 不再全表扫）。前缀可为空（单列索引纯范围）。不满足形态返回 `Ok(None)`，
    /// 调用方回退哈希等值路径 / 全表扫描，语义不变。
    ///
    /// 正确性策略（保守放宽 + 复滤兜底，"多扫不算错，漏扫才是错"）：
    /// - 边界一律按**闭区间**收集（下界 Included、上界收集到 `<= hi`），忽略
    ///   $gt/$lt 的严格性——精确判定交给 `filter_rows` 复滤。f64 精度塌缩
    ///   （>2^53 的 i64）与混型边界只会导致**过包含**（多取几行再被滤掉），
    ///   欠包含（漏行）不可能发生。
    /// - 前缀候选值或范围边界不可序化（数组/对象）→ 整条放弃范围路径（返回
    ///   None），绝不跳过个别行——跳行 = 漏行 = 错结果。
    /// - 范围算子为纯数值语义（`filter_rows` 的 Gt/Lt 走 `as_f64`），字符串行
    ///   本就不被复滤命中；但字符串**界值**同理放弃（OrdKeyPart::Str 与数值列
    ///   的全序交错会切错区间），回退全扫保证正确。
    /// - cost gate：切分命中行键数超过表行数 30% → 放弃（逐行 `storage.get`
    ///   比批量扫描更贵，不做"全表扫的昂贵版"）。
    fn probe_range(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
        required: Option<&HashSet<String>>,
    ) -> PksResult<Option<Vec<Row>>> {
        if entity.indexes.is_empty() {
            return Ok(None);
        }
        // 形态匹配 + 选索引：跳过表达式键索引；取「前缀最长且形态合法」者。
        let mut best: Option<(&IndexMeta, usize, Vec<Vec<OrdKeyPart>>)> = None; // (索引, 范围列下标, 前缀组合)
        for idx in entity.indexes.values() {
            if idx.has_expression_key() {
                continue;
            }
            let cols = idx.plain_key_columns();
            let Some((range_pos, prefix_sets)) = range_shape_of(&cols, filters) else {
                continue;
            };
            // 前缀更长者优先（更精确的切分）；同长保持首个（HashMap 无序，择一即可）。
            if best.as_ref().is_none_or(|(_, _, p)| p.len() < prefix_sets.len()) {
                best = Some((idx, range_pos, prefix_sets));
            }
        }
        let Some((idx, range_pos, prefix_sets)) = best else {
            return Ok(None);
        };

        // 缓存可用性：与 probe 同一纪元栅栏 + 增量账本兑现（Phase 2）。
        if !self.ensure_cache_current(table, storage, entity)? {
            return Ok(None); // 栅栏弃装 / 兑现中并发失效 → 回退全扫
        }
        let Some(cache) = self.caches.get(table) else {
            return Ok(None);
        };
        let Some(sorted) = cache.sorted.get(&idx.name) else {
            return Ok(None);
        };

        // 形态 A（有范围列）：保守闭区间边界（$gt/$gte 取最小为 lo，$lt/$lte
        // 取最大为 hi；非数值界 = 复滤语义外 → 放弃）。
        // 形态 B（prefix-only，range_pos == 键列数）：无范围列，区间退化为
        // 前缀本身（下界 = prefix 精确元组，上界靠 prefix 失配 break）。
        let idx_cols = idx.plain_key_columns();
        let prefix_only = range_pos >= idx_cols.len();
        let (lo, hi) = if prefix_only {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            match numeric_bounds_of(filters.get(idx_cols[range_pos])) {
                Some(b) => b,
                None => return Ok(None),
            }
        };

        // 前缀组合 → 逐组合切子空间并集（同前缀元组在 BTreeMap 中连续）。
        // 空前缀（单列/首列纯范围）= 单一全空间组合，同样进入循环。
        let prefix_combos: Vec<Vec<OrdKeyPart>> = if prefix_sets.is_empty() {
            vec![Vec::new()]
        } else {
            cartesian_parts(&prefix_sets)
        };
        let mut seen: HashSet<i64> = HashSet::new();
        let mut hit_keys: Vec<i64> = Vec::new();
        for prefix in prefix_combos {
            // 形态 A：下界 = 前缀 + lo 数值分量（区间从 lo 起）；
            // 形态 B：下界 = 前缀精确元组（OrdKeyTuple 前缀更短更小，从 >=prefix
            // 起保证等值行不漏；区间终点靠 prefix 失配 break）。
            let lower = if prefix_only {
                OrdKeyTuple(prefix.clone())
            } else {
                match make_probe_bound(&prefix, lo) {
                    Ok(b) => b,
                    Err(()) => return Ok(None), // 边界不可序化（理论上 lo 已过滤，防御）
                }
            };
            for (tuple, keys) in sorted
                .range((Bound::Included(lower), Bound::Unbounded))
            {
                // 前缀失配 → 已越过该组合的连续区间，切下一个组合。
                if !tuple_has_prefix(tuple, &prefix) {
                    break;
                }
                // 第 range_pos 分量越过上界（闭）→ 该组合区间结束。
                // 形态 B 无范围列（range_pos 越界），此检查短路跳过。
                if !prefix_only
                    && ord_part(&tuple.0[range_pos], &OrdKeyPart::Num(hi))
                        == std::cmp::Ordering::Greater
                {
                    break;
                }
                for k in keys {
                    if seen.insert(*k) {
                        hit_keys.push(*k);
                    }
                }
            }
        }

        // cost gate：命中过多时逐行点查劣于批量扫描，放弃下推。
        const MAX_SELECTIVITY: f64 = 0.30;
        if hit_keys.len() as f64 > MAX_SELECTIVITY * cache.row_count.max(1) as f64 {
            return Ok(None);
        }

        // 🔴 index-only 覆盖索引：请求列 ⊆ 覆盖列时直接从内存索引合成，绕开 storage.get 冷区拼行。
        if let Some(req_cols) = required {
            if index_covers(idx, req_cols) {
                if let Some(rows) = synthesize_rows(&*cache, &idx.name, &hit_keys, req_cols) {
                    let filtered = filter_rows(rows, filters);
                    if filtered.is_empty() {
                        return Ok(None);
                    }
                    return Ok(Some(filtered));
                }
            }
        }
        let mut hit_rows: Vec<Row> = Vec::with_capacity(hit_keys.len());
        for k in &hit_keys {
            if let Ok(Some(arc_row)) = storage.get(table, *k) {
                hit_rows.push((*arc_row).clone());
            }
        }
        if hit_rows.is_empty() {
            return Ok(None);
        }
        // 复滤兜底：闭区间放宽 + f64 精度 + 前缀 $in 语义都在这里精确化。
        let filtered = filter_rows(hit_rows, filters);
        if filtered.is_empty() {
            Ok(None)
        } else {
            Ok(Some(filtered))
        }
    }

    /// 建 UNIQUE 索引时的既有数据预检：扫描全表，若发现重复键返回该键（供报错信息展示）。
    /// 返回 `None` 表示无重复（可安全建唯一索引）。
    pub fn unique_violation_existing(
        &self,
        table: &str,
        meta: &IndexMeta,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
    ) -> PksResult<Option<Vec<Value>>> {
        if !meta.unique {
            return Ok(None);
        }
        let rows: Vec<Row> = storage.scan(table)?;
        let mut seen: HashSet<Vec<String>> = HashSet::new();
        for row in &rows {
            let r: &ColumnResolver<'_> = &|c: &str| row_json(row, c);
            let Some(parts) = self.compute_key(meta, r) else {
                continue; // NULL / 不可求值键不计入重复
            };
            let composite = parts.split(KEY_SEP).map(|s| s.to_string()).collect::<Vec<_>>();
            if !seen.insert(composite.clone()) {
                return Ok(Some(composite.into_iter().map(Value::String).collect()));
            }
        }
        // entity 仅用于保持签名一致（未来可扩展按表裁剪），此处无额外使用。
        let _ = entity;
        Ok(None)
    }

    /// 计算某行值集合在给定索引下的复合键字符串（供写路径 / 批量去重复用）。
    ///
    /// 任一键列 NULL / 不可求值返回 `None`（UNIQUE 不计重复，符合 SQL 语义）。
    /// 内部用闭包把 `HashMap` 行值适配为 [`ColumnResolver`]，复用 [`SqlIndexStore::compute_key`]。
    pub fn compute_index_key_string(
        &self,
        meta: &IndexMeta,
        values: &HashMap<String, Value>,
    ) -> Option<String> {
        let r: &ColumnResolver<'_> = &|c: &str| values.get(c).cloned();
        self.compute_key(meta, r)
    }

    /// 写路径 UNIQUE 强制：给定新行值（UPDATE 须传入合并后完整行），计算其复合键，
    /// 扫描既有行（排除 `exclude_row_key`，即本次被更新的旧行）检查是否冲突。
    /// 返回 `true` 表示存在重复键（应拒绝写入）。
    pub fn enforce_unique(
        &self,
        table: &str,
        meta: &IndexMeta,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
        new_values: &HashMap<String, Value>,
        exclude_row_key: Option<i64>,
    ) -> PksResult<bool> {
        if !meta.unique {
            return Ok(false);
        }
        let Some(new_key) = self.compute_index_key_string(meta, new_values) else {
            return Ok(false); // 新行键为 NULL / 不可求值，UNIQUE 不计重复
        };

        // 🔴 Phase 2 缓存化：键桶点查替代全表扫（此前批插 N 行 = N 次
        // storage.scan——每行 UNIQUE 校验全表扫一遍，真实性能缺陷）。
        // 缓存含**未兑现账本**时不得用于唯一判定（本批前序行的账可能还没进
        // 缓存）——先强制兑现（ensure_cache_current），仍拿不到新鲜缓存或
        // 账本非空（并发写在途）则回退全表扫（正确性优先）。
        let cache_ready = self.ensure_cache_current(table, storage, entity)?
            && !self.ledgers.get(table).map(|l| !l.is_empty()).unwrap_or(false);
        if cache_ready {
            if let Some(cache) = self.caches.get(table) {
                // 键桶存在 → 撞键判定（排除自身）；键桶/索引面不存在 → 无撞键。
                if let Some(bucket) = cache
                    .maps
                    .get(&meta.name)
                    .and_then(|m| m.get(&new_key))
                {
                    return Ok(bucket.iter().any(|k| Some(*k) != exclude_row_key));
                }
                return Ok(false);
            }
        }


        // 回退路径（无新鲜缓存 / 账本在途）：全表扫语义（与原实现一致）。
        self.scan_unique_collision(table, meta, storage, &new_key, exclude_row_key)
    }

    /// [`Self::enforce_unique`] 的无 EntityDef 回退（表未注册的不应发生路径）：
    /// 仅做原全表扫语义，不触碰缓存。
    pub fn enforce_unique_fallback(
        &self,
        table: &str,
        meta: &IndexMeta,
        storage: &Arc<dyn StorageBackend>,
        new_values: &HashMap<String, Value>,
        exclude_row_key: Option<i64>,
    ) -> PksResult<bool> {
        if !meta.unique {
            return Ok(false);
        }
        let Some(new_key) = self.compute_index_key_string(meta, new_values) else {
            return Ok(false);
        };
        self.scan_unique_collision(table, meta, storage, &new_key, exclude_row_key)
    }

    /// 全表扫唯一冲突检测（缓存化路径与回退路径共用的原语义）。
    fn scan_unique_collision(
        &self,
        table: &str,
        meta: &IndexMeta,
        storage: &Arc<dyn StorageBackend>,
        new_key: &str,
        exclude_row_key: Option<i64>,
    ) -> PksResult<bool> {
        let new_parts: Vec<String> = new_key.split(KEY_SEP).map(|s| s.to_string()).collect();
        let rows: Vec<Row> = storage.scan(table)?;
        for row in &rows {
            if let Some(excl) = exclude_row_key {
                if row.key == excl {
                    continue;
                }
            }
            let r: &ColumnResolver<'_> = &|c: &str| row_json(row, c);
            let Some(parts) = self.compute_key(meta, r) else {
                continue;
            };
            let parts: Vec<String> = parts.split(KEY_SEP).map(|s| s.to_string()).collect();
            if parts == new_parts {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// 行取列值 → JSON（供表达式 / 谓词求值）。
fn row_json(row: &Row, col: &str) -> Option<Value> {
    let names = row.field_names.as_ref();
    let pos = names.iter().position(|n| n == col)?;
    row.values.get(pos).map(|cv| cv.to_json_value())
}

/// 判断过滤值是否为「等值字面量」（纯标量，而非带 `$gt` 等运算符的对象）。
fn is_equality_literal(v: &Value) -> bool {
    !v.is_object()
}

/// 是否为 `$in` 列表算子（IN 下推用）：对象 `{"$in": [...]}`，且数组非空。
fn is_in_list(v: &Value) -> bool {
    matches!(
        v,
        Value::Object(o) if o.get("$in").and_then(|a| a.as_array()).map_or(false, |a| !a.is_empty())
    )
}

/// 是否为 `$nin` 列表算子（NOT IN 下推用）：对象 `{"$nin": [...]}`，且数组非空。
fn is_nin_list(v: &Value) -> bool {
    matches!(
        v,
        Value::Object(o) if o.get("$nin").and_then(|a| a.as_array()).map_or(false, |a| !a.is_empty())
    )
}

/// 取某复合键索引中第 `col_pos` 列的去重值域（来自已构建的内存倒排表）。
///
/// 遍历该索引所有复合键，按 `KEY_SEP` 切分后取第 `col_pos` 段，去重返回。
/// `$nin` 下推时用于求「该列全部去重值 − 排除集」中的「全部去重值」部分。
fn distinct_column_values(
    cache: &TableIndexCache,
    idx_name: &str,
    col_pos: usize,
) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    if let Some(map) = cache.maps.get(idx_name) {
        for key in map.keys() {
            let parts: Vec<&str> = key.split(KEY_SEP).collect();
            if let Some(p) = parts.get(col_pos) {
                set.insert((*p).to_string());
            }
        }
    }
    set.into_iter().collect()
}

/// 从行值构造索引的有序复合键（各键列原值 → OrdKeyTuple）。
/// 任一分量不可序化（数组/对象）时返回 None——该行不入有序面（范围路径
/// 覆盖不到，由 filter_rows 二次过滤与全扫兜底保证正确性）。
/// 范围形态匹配：给定索引键列与过滤条件，两种命中形态——
/// A.「前缀连续列全部等值/IN + 紧邻下一列含范围算子」返回 `(范围列下标, 前缀候选集)`；
/// B.（Phase 1b）全部键列等值/IN、无范围列 → 返回 `(cols.len(), 前缀候选集)`，
///    调用侧切前缀闭区间（等值点查也能走有序面，与哈希面语义等价、互为冗余）。
///
/// - 前缀列接受等值字面量或 `$in` 列表（`$nin` 语义为差集，非连续区间，不受理）。
/// - 跳列（a 等值、b 无约束、c 范围）不命中——BTreeMap 复合键的连续性只对
///   前缀成立，中列无界的行散布在全键空间。
fn range_shape_of<'a>(
    cols: &[&'a str],
    filters: &HashMap<String, Value>,
) -> Option<(usize, Vec<Vec<OrdKeyPart>>)> {
    let mut prefix_sets: Vec<Vec<OrdKeyPart>> = Vec::new();
    for (pos, col) in cols.iter().enumerate() {
        let Some(v) = filters.get(*col) else {
            break; // 该列无约束 → 前缀到此为止；下一列必须是范围列
        };
        if is_equality_literal(v) {
            match OrdKeyPart::from_value(v) {
                Some(p) => prefix_sets.push(vec![p]),
                None => return None, // 不可序化前缀值 → 整条放弃
            }
        } else if is_in_list(v) {
            let empty: Vec<Value> = Vec::new();
            let arr = v.get("$in").and_then(|a| a.as_array()).unwrap_or(&empty);
            let mut set: Vec<OrdKeyPart> = Vec::with_capacity(arr.len());
            for item in arr {
                match OrdKeyPart::from_value(item) {
                    Some(p) => set.push(p),
                    None => return None,
                }
            }
            if set.is_empty() {
                return None; // $in 空列表 → 无候选（交由哈希面返回空/全扫）
            }
            prefix_sets.push(set);
        } else if has_range_op(v) {
            // 前缀结束，本列是范围列：检查前缀非空性由调用侧语义决定（空前缀 =
            // 单列/首列纯范围，合法）。
            return Some((pos, prefix_sets));
        } else {
            // 其他算子（$nin/$ne/like 等）不构成连续区间，前缀断裂。
            break;
        }
    }
    // Phase 1b（2026-10-06）：prefix-only 命中——全部键列都等值/IN 且无范围列。
    // 返回 range_pos = cols.len() 表示「无范围列」，调用侧切前缀闭区间
    //（与范围路径同一套 BTreeMap 前缀机制，不再要求必须有范围算子）。
    // 注意：仅当循环自然耗尽（没有 break 早退）才允许命中——break 意味着
    // 存在无约束/不可受理的中间列（跳列形态），BTreeMap 连续性对部分前缀
    // 不成立，必须拒绝。
    if prefix_sets.len() == cols.len() {
        return Some((cols.len(), prefix_sets));
    }
    None
}

/// 过滤值是否含范围算子（对象且至少含 $gt/$gte/$lt/$lte 之一）。
fn has_range_op(v: &Value) -> bool {
    v.as_object().is_some_and(|o| {
        o.contains_key("$gt") || o.contains_key("$gte") || o.contains_key("$lt") || o.contains_key("$lte")
    })
}

/// 提取范围列的保守闭区间边界（任何 $gt/$gte 取最小为 lo，任何 $lt/$lte 取最大
/// 为 hi）。非数值界返回 None——filter_rows 的范围算子是纯数值语义（as_f64），
/// 字符串界切出的区间必与复滤结果不符，放弃范围路径回退全扫。
fn numeric_bounds_of(v: Option<&Value>) -> Option<(f64, f64)> {
    let obj = v?.as_object()?;
    let mut lo = f64::NEG_INFINITY;
    let mut hi = f64::INFINITY;
    let mut has = false;
    for key in ["$gt", "$gte", "$lt", "$lte"] {
        match obj.get(key) {
            None => continue,
            Some(b) => {
                // 界存在但非数值：filter_rows 范围算子是纯数值语义（as_f64），
                // 切出的区间必与复滤结果不符——整体放弃回退全扫。
                let Some(bound) = b.as_f64() else {
                    return None;
                };
                if !bound.is_finite() {
                    return None; // ±∞ 不可能出现在 JSON Number，防御
                }
                has = true;
                match key {
                    "$gt" | "$gte" => {
                        if bound > lo {
                            lo = bound;
                        }
                    }
                    _ => {
                        if bound < hi {
                            hi = bound;
                        }
                    }
                }
            }
        }
    }
    if !has || lo > hi {
        return None; // 无范围算子，或矛盾区间（lo > hi，复滤必空——交全扫兜底）
    }
    Some((lo, hi))
}

/// 由前缀组合与下界构造 BTreeMap 探测起点（前缀分量 + 下界分量）。
/// 下界已由 numeric_bounds_of 保证数值，此函数理论上不失败（防御性 Option）。
fn make_probe_bound(prefix: &[OrdKeyPart], lo: f64) -> Result<OrdKeyTuple, ()> {
    let mut parts = prefix.to_vec();
    parts.push(OrdKeyPart::Num(lo));
    Ok(OrdKeyTuple(parts))
}

/// 元组是否以给定前缀开头（逐分量 ord_part 全等）。
fn tuple_has_prefix(tuple: &OrdKeyTuple, prefix: &[OrdKeyPart]) -> bool {
    if tuple.0.len() < prefix.len() {
        return false;
    }
    tuple
        .0
        .iter()
        .zip(prefix.iter())
        .all(|(a, b)| ord_part(a, b) == std::cmp::Ordering::Equal)
}

/// 有序键分量的笛卡尔积（`cartesian_keys` 的 OrdKeyPart 版）。
fn cartesian_parts(sets: &[Vec<OrdKeyPart>]) -> Vec<Vec<OrdKeyPart>> {
    let mut acc: Vec<Vec<OrdKeyPart>> = vec![Vec::new()];
    for set in sets {
        if set.is_empty() {
            return Vec::new();
        }
        let mut next: Vec<Vec<OrdKeyPart>> = Vec::with_capacity(acc.len() * set.len());
        for prefix in &acc {
            for part in set {
                let mut p = prefix.clone();
                p.push(part.clone());
                next.push(p);
            }
        }
        acc = next;
    }
    acc
}

/// 从行值构造索引的有序复合键（各键列原值 → OrdKeyTuple）。
/// 任一分量不可序化（数组/对象）时返回 None——该行不入有序面（范围路径
/// 覆盖不到，由 filter_rows 二次过滤与全扫兜底保证正确性）。
fn ord_key_of(meta: &IndexMeta, resolve: &ColumnResolver<'_>) -> Option<OrdKeyTuple> {
    let mut parts: Vec<OrdKeyPart> = Vec::with_capacity(meta.keys.len());
    for kp in &meta.keys {
        match kp {
            IndexKeyPart::Column(c) => {
                let v = resolve(c)?;
                if v.is_null() { return None; } // NULL 不入有序面（与哈希面 compute_key 口径一致）
                parts.push(OrdKeyPart::from_value(&v)?);
            }
            IndexKeyPart::Expression(expr) => {
                let v = eval_key(expr, resolve)?;
                if v.is_null() { return None; }
                parts.push(OrdKeyPart::from_value(&v)?);
            }
        }
    }
    if parts.is_empty() { return None; }
    Some(OrdKeyTuple(parts))
}

/// 多列候选集的笛卡尔积 → 复合键字符串列表（以 `sep` 拼接）。
///
/// 单列索引时 `sets` 只有一个元素，退化为该列候选集本身（`sep` 不起作用），与单键
/// 下推的「并集 / 全键−排除集」语义一致；多列索引则取各列候选的笛卡尔积（#48 质量深化）。
/// 任一列候选集为空 → 整体无候选（返回空 vec）。
fn cartesian_keys(sets: &[Vec<String>], sep: char) -> Vec<String> {
    if sets.is_empty() {
        return Vec::new();
    }
    let mut acc: Vec<String> = vec![String::new()];
    for set in sets {
        if set.is_empty() {
            return Vec::new();
        }
        let mut next: Vec<String> = Vec::with_capacity(acc.len() * set.len());
        for prefix in &acc {
            for s in set {
                if prefix.is_empty() {
                    next.push(s.clone());
                } else {
                    next.push(format!("{}{}{}", prefix, sep, s));
                }
            }
        }
        acc = next;
    }
    acc
}

// ─────────────────────────────────────────────────────────────────────────────
// 单元测试（Phase 1 有序化 + epoch 栅栏 + cost gate）
// ─────────────────────────────────────────────────────────────────────────────
/// 判断请求所需列集合是否被某索引覆盖（键列 + INCLUDE 列）。
/// 大小写不敏感：请求列经 translator 小写化，实体列名保名。
fn index_covers(idx: &IndexMeta, required: &HashSet<String>) -> bool {
    let covered: HashSet<String> = idx
        .plain_key_columns()
        .iter()
        .map(|c| c.to_lowercase())
        .chain(idx.include.iter().map(|c| c.to_lowercase()))
        .collect();
    required.iter().all(|c| covered.contains(&c.to_lowercase()))
}

/// 从覆盖索引列值旁路合成命中行（index-only）：完全绕开 `storage.get` 冷区拼行。
/// 返回 `None` 表示某命中行在旁路缺失（应回退全扫，正确性优先）。
fn synthesize_rows(
    cache: &TableIndexCache,
    idx_name: &str,
    hit_keys: &[i64],
    required: &HashSet<String>,
) -> Option<Vec<Row>> {
    let included = cache.included.get(idx_name)?;
    // 输出列序稳定（按列名排序）；下游按 HashMap 投影，顺序无关正确性。
    let mut cols: Vec<String> = required.iter().cloned().collect();
    cols.sort();
    let mut rows = Vec::with_capacity(hit_keys.len());
    for &k in hit_keys {
        let cv = included.get(&k)?;
        let mut names: Vec<String> = Vec::with_capacity(cols.len());
        let mut values: SmallVec<[CompactValue; 8]> = SmallVec::new();
        for c in &cols {
            let v = cv.get(c).cloned().unwrap_or(Value::Null);
            names.push(c.clone());
            values.push(CompactValue::from_json_value(v));
        }
        rows.push(Row {
            key: k,
            field_names: Arc::new(names),
            values,
            system_values: HashMap::new(),
        });
    }
    Some(rows)
}

// ── plan ③：SQL 二级索引缓存落盘（restart 免全表扫，2026-10-06） ──────────
//
// 设计（mirror plan56 大 ZSet 物化表「版本键 + 三重校验防陈旧快照」范式）：
// - 落盘内容 = 内存倒排表（maps / sorted / included）+ 版本键 seq + 身份 table。
// - 版本键 = `storage.table_seq`（PAX v5 头写代际，跨重启持久）。落盘时记录
//   seq；加载时与当前 storage seq 比对：一致 ⇒ 数据未变 ⇒ 复用；不一致 ⇒ 陈旧
//   ⇒ 删文件重建。**永不读陈旧快照**。
// - 三重校验（任一不过 ⇒ 当无文件 ⇒ 重建）：magic/格式版本 ∧ 身份(table 名) ∧
//   FNV 校验和 ∧ seq 匹配。坏文件/陈旧文件一律删除，绝不带病服役。
// - 门控：env `PKS_INDEX_CACHE_DIR` 未设 ⇒ 关闭落盘（零行为变更，ephemeral 口径）。
// - 降级：storage 非 PaxBackend（如分布式 ShardBackend）⇒ `resolve_storage_seq`
//   返回 None ⇒ 不落盘（分布式一致性由 Raft 另管）。
// - 权威化（plan61 P0.1，2026-10-07）：快照加载后按恢复键集点查对账
//   （correct_loaded_cache_from_recovery）——快照扫描后至崩溃前的写由
//   `PaxBackend::index_recovery_keys`（pax.wal ∪ pax.wal.old ∪ bitcask 热区，
//   与 backend open 路径重放面对齐）圈键，逐键 storage.get 取重启后存储真相，
//   remove-then-add 幂等修正。键数超 CORRECTION_RECONCILE_CAP ⇒ 放弃修正
//   ⇒ 全扫重建（成本同级，宁重建不陈旧）。对账后的缓存自愈落盘。
//
// 与 Phase 2 增量账本的关系：账本解决「进程内写即失效」；本模块解决「重启重建」，
// 且对账面覆盖显式事务（COMMIT 批量刷盘走 mark_dirty 的写）——WAL 不区分路径，
// 对账按存储真相逐键收敛，两机制正交。对账修正无需账本落盘（账本仍进程内）。

const IDX_CACHE_MAGIC: u32 = 0x504B_4943; // "PKIC"
const IDX_CACHE_VERSION: u32 = 1;

/// 落盘目录（None = 关闭落盘）。读 env 而非 static：装配期可注入，测试可 override。
fn idx_cache_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("PKS_INDEX_CACHE_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

/// 表名 → 稳定 64 位 FNV-1a（跨重启稳定；用作文件名 + 分片子目录）。
fn idx_cache_hash(table: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in table.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 分片子目录（hash 高 8 位 → 256 子目录，单目录文件数治理）。
fn idx_cache_shard(dir: &std::path::Path, table: &str) -> std::path::PathBuf {
    dir.join(format!("{:02x}", (idx_cache_hash(table) >> 56) as u8))
}

/// 落盘文件完整路径（文件名 = hash16；碰撞由 load 身份校验兜底）。
fn idx_cache_path(dir: &std::path::Path, table: &str) -> std::path::PathBuf {
    idx_cache_shard(dir, table).join(format!("{:016x}.idxcache", idx_cache_hash(table)))
}

// ── plan61 P0.1 剩余半步：增量持久化格式（2026-10-08）─────────────────────
//
// 动机：bench sql_index_persist_cost_20261007_v3 实测 C1/C2 写路径 270-415ms
// 全部由 serde_json 全量快照重落盘支配（19.5MB/次）。根治 = 快照 + 增量层
//（PAX-SSTable 同构）：
// - `.idxcache`：全量快照（build/compaction 时写，O(全表)）；
// - `.idxdelta`：JSONL 追加日志（每轮账本兑现后 append，O(本轮条目)）；
// - 加载 = 快照 + delta 逐行重放（同 apply_ledger_entry 语义），任何坏行
//   停止该处（尾部撕裂纪律，同 wal_replay）；
// - 正确性不依赖 delta 完整：加载后照走 recovery 对账闭环
//   （correct_loaded_cache_from_recovery）——delta 丢失/损坏最坏退化为
//   对账多补几键，绝不读陈旧快照（BATCH-29 纪律不破）；
// - delta 条数超 DELTA_COMPACT_CAP ⇒ 全量快照 + 清 delta（摊还）。

/// delta 追加日志条数上限：超过即一次全量快照收敛 + 清空 delta。
/// 量级对齐 LEDGER_HARD_CAP（内存账本同一失速线）。
const DELTA_COMPACT_CAP: usize = 4096;

/// delta 文件路径（与快照同分片子目录）。
fn idx_delta_path(dir: &std::path::Path, table: &str) -> std::path::PathBuf {
    idx_cache_shard(dir, table).join(format!("{:016x}.idxdelta", idx_cache_hash(table)))
}

/// delta 行（JSONL）。字段语义与 LedgerEntry 一致（三态）。
#[derive(Serialize, Deserialize)]
struct DeltaLine {
    row_key: i64,
    old_values: Option<HashMap<String, Value>>,
    new_values: Option<HashMap<String, Value>>,
}

/// 追加一批账目到 delta 日志（best-effort：失败仅损失增量持久化，快照+对账
/// 兜底不受影响）。快照不存在（未落盘/已失效）静默跳过——不孤儿生长 delta。
fn append_delta(dir: &std::path::Path, table: &str, ledger: &[LedgerEntry]) {
    if ledger.is_empty() {
        return;
    }
    let shard = idx_cache_shard(dir, table);
    if !shard.exists() {
        return;
    }
    let path = idx_delta_path(dir, table);
    let mut buf = String::with_capacity(ledger.len() * 128);
    for e in ledger {
        if let Ok(line) = serde_json::to_string(&DeltaLine {
            row_key: e.row_key,
            old_values: e.old_values.clone(),
            new_values: e.new_values.clone(),
        }) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    use std::io::Write;
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let _ = f.write_all(buf.as_bytes());
}

/// 全量快照收敛：写快照 + 清 delta（超帽摊还 / compaction 点调用）。
/// 快照失败保留 delta（下次再试）；成功才清。
fn persist_snapshot_compact(dir: &std::path::Path, table: &str, cache: &TableIndexCache, seq: u64) {
    if persist_cache_to(dir, table, cache, seq) {
        let _ = std::fs::remove_file(idx_delta_path(dir, table));
    }
}

/// 重放 delta 进缓存（加载路径）。返回重放条数；文件缺失 = 0。
/// 坏行（JSON 解析失败）停止该处——尾部撕裂纪律；已重放部分保留
///（加载后对账闭环兜正确性）。
fn replay_delta_into(
    dir: &std::path::Path,
    table: &str,
    cache: &mut TableIndexCache,
    entity: &crate::entity::EntityDef,
) -> usize {
    let Ok(content) = std::fs::read_to_string(idx_delta_path(dir, table)) else {
        return 0;
    };
    let mut n = 0usize;
    let mut delta: i64 = 0;
    for line in content.lines() {
        if line.is_empty() {
            continue;
        }
        let Ok(dl) = serde_json::from_str::<DeltaLine>(line) else {
            break; // 坏行/撕裂尾：停止（已重放部分有效）
        };
        let entry = LedgerEntry {
            row_key: dl.row_key,
            old_values: dl.old_values,
            new_values: dl.new_values,
        };
        delta += apply_ledger_entry(cache, entity, &entry);
        n += 1;
        if n >= DELTA_COMPACT_CAP {
            break; // 超帽防御：残余交给对账闭环
        }
    }
    if delta != 0 {
        cache.row_count = (cache.row_count as i64 + delta).max(0) as usize;
    }
    n
}

/// delta 当前条数（超帽判定用；文件缺失 = 0）。
fn delta_len(dir: &std::path::Path, table: &str) -> usize {
    let Ok(content) = std::fs::read_to_string(idx_delta_path(dir, table)) else {
        return 0;
    };
    content.lines().filter(|l| !l.is_empty()).count()
}

/// 盘上缓存结构（含版本键 + 身份 + 三重校验所需字段）。与内存 `TableIndexCache`
/// 解耦，便于格式演进（新增字段不影响旧版校验逻辑）。
///
/// 注意：serde_json 不支持非字符串 map 键，故 `sorted`（`OrdKeyTuple` 键）与
/// `included`（行键 i64 键）以「键值对序列」落盘，加载时重建为 BTreeMap/HashMap。
#[derive(Serialize, Deserialize)]
struct PersistedCache {
    magic: u32,
    version: u32,
    table: String,
    seq: u64,
    row_count: usize,
    maps: HashMap<String, HashMap<String, Vec<i64>>>,
    sorted: HashMap<String, Vec<(OrdKeyTuple, Vec<i64>)>>,
    included: HashMap<String, Vec<(i64, HashMap<String, Value>)>>,
}

/// 轻量内容校验和（FNV-1a 64，无新依赖，足以侦测落盘损坏/截断）。
fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 版本键来源：storage 向下转型 PaxBackend 取 table_seq；非 PaxBackend ⇒ None（降级不落盘）。
fn resolve_storage_seq(storage: &Arc<dyn StorageBackend>, table: &str) -> Option<u64> {
    storage
        .as_any()
        .downcast_ref::<pks_storage::pax_backend::PaxBackend>()
        .map(|p| p.table_seq(table))
}

/// 落盘当前内存缓存到指定目录（原子写 tmp + rename）；返回是否成功。
/// 调用点：build 成功 / ledger replay 成功后。
fn persist_cache_to(dir: &std::path::Path, table: &str, cache: &TableIndexCache, seq: u64) -> bool {
    let shard = idx_cache_shard(dir, table);
    if std::fs::create_dir_all(&shard).is_err() {
        return false;
    }
    let payload = PersistedCache {
        magic: IDX_CACHE_MAGIC,
        version: IDX_CACHE_VERSION,
        table: table.to_string(),
        seq,
        row_count: cache.row_count,
        maps: cache.maps.clone(),
        sorted: cache
            .sorted
            .iter()
            .map(|(name, btm)| {
                (
                    name.clone(),
                    btm.iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect::<Vec<_>>(),
                )
            })
            .collect(),
        included: cache
            .included
            .iter()
            .map(|(name, m)| {
                (
                    name.clone(),
                    m.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>(),
                )
            })
            .collect(),
    };
    let Ok(body) = serde_json::to_vec(&payload) else {
        return false;
    };
    let crc = fnv64(&body);
    let mut buf = Vec::with_capacity(8 + body.len());
    buf.extend_from_slice(&crc.to_le_bytes());
    buf.extend_from_slice(&body);
    let final_path = idx_cache_path(dir, table);
    let tmp = shard.join(format!(".{:016x}.tmp", idx_cache_hash(table)));
    if std::fs::write(&tmp, &buf).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, &final_path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// 对账修正帽：恢复键集超过此数 ⇒ 放弃修正走全扫重建（点查对账成本与重建
/// 同级时的止损线；量级对齐 HOT_REGION_MAX_ROWS 水位 + 常规 WAL 尾）。
const CORRECTION_RECONCILE_CAP: usize = 8192;

/// 落盘缓存加载后的恢复对账（plan61 P0.1 权威化核心，2026-10-07）。
///
/// 快照建于某次扫描；扫描后至崩溃前的写由 [`PaxBackend::index_recovery_keys`]
/// 圈键（pax.wal ∪ pax.wal.old ∪ bitcask 热区，与 backend open 路径重放面对齐），
/// 逐键 `storage.get` 取**重启后存储真相**：有行 ⇒ remove-then-add（幂等 upsert，
/// 消化「快照已见旧值 / WAL 追写同键」两种交错）；无行 ⇒ 全面摘除（消化快照后
/// 删除）。键值一律以点查为准——WAL 的 Update 是部分列（update_with_txn 注释），
/// 不做 op 值重建，绕开全部合并语义坑。
///
/// 返回 `Some((修正后缓存, 是否动过键))`；任何失败（降级面 / 恢复键超帽 / 摘旧
/// 键不可重建 / 点查失败）⇒ `None`（调用方回退全扫重建——加速层永不允许带病
/// 服役，BATCH-29）。WAL 关闭（ephemeral/聚类）⇒ 键集为空 ⇒ 原样返回。
fn correct_loaded_cache_from_recovery(
    mut cache: TableIndexCache,
    table: &str,
    storage: &Arc<dyn StorageBackend>,
    entity: &crate::entity::EntityDef,
) -> Option<(TableIndexCache, bool)> {
    let backend = storage
        .as_any()
        .downcast_ref::<pks_storage::pax_backend::PaxBackend>()?;
    let keys = backend.index_recovery_keys(table).ok()?;
    if keys.len() > CORRECTION_RECONCILE_CAP {
        return None;
    }
    if keys.is_empty() {
        return Some((cache, false));
    }
    let mut delta: i64 = 0;
    for k in keys {
        // 摘旧（included 同源重建旧键；键列不在覆盖面 ⇒ 无法精确摘除 ⇒ 放弃修正）
        let removed = remove_row_key_everywhere(&mut cache, entity, k)?;
        match storage.get(table, k) {
            Ok(Some(row)) => {
                let vals: HashMap<String, Value> = row
                    .field_names
                    .iter()
                    .zip(row.values.iter())
                    .map(|(n, v)| (n.clone(), v.to_json_value()))
                    .collect();
                let entry = LedgerEntry {
                    row_key: k,
                    old_values: None,
                    new_values: Some(vals),
                };
                apply_ledger_entry(&mut cache, entity, &entry);
                // row_count 口径：重发键（快照已见、WAL 重写）remove-then-add 后
                // 行数不变，只有真新增才 +1——apply_ledger_entry 的 Insert 分支
                // 无法区分「新增」与「对账重发」，delta 由 removed 在此判定。
                if !removed {
                    delta += 1;
                }
            }
            Ok(None) => {
                if removed {
                    delta -= 1;
                }
            }
            Err(_) => return None,
        }
    }
    if delta != 0 {
        cache.row_count = (cache.row_count as i64 + delta).max(0) as usize;
    }
    Some((cache, true))
}

/// 按**行键**（非索引键）从缓存全部索引面摘除该行：maps / sorted / included。
/// 旧索引键经 `included` 覆盖值重建（build 与增量账本同源保证：行在 maps/sorted
/// ⇒ 行在 included）。返回 `None` = 重建失败（表达式键引用未覆盖列等）⇒ 调用方
/// 放弃修正走全扫；`Some(false)` = 行本就不在任何索引面（no-op）。
fn remove_row_key_everywhere(
    cache: &mut TableIndexCache,
    entity: &crate::entity::EntityDef,
    row_key: i64,
) -> Option<bool> {
    let mut removed_any = false;
    for idx in entity.indexes.values() {
        let old_vals = match cache.included.get_mut(&idx.name) {
            Some(inc) => inc.remove(&row_key),
            None => None,
        };
        let Some(vals) = old_vals else {
            continue; // 行不在该索引面 ⇒ 同源不变式 ⇒ maps/sorted 亦无
        };
        let r: &ColumnResolver<'_> = &|c: &str| vals.get(c).cloned();
        let key_str = eval_entry_key(idx, r)?;
        if let Some(buckets) = cache.maps.get_mut(&idx.name)
            && let Some(bucket) = buckets.get_mut(&key_str)
        {
            bucket.retain(|k| *k != row_key);
            if bucket.is_empty() {
                buckets.remove(&key_str);
            }
        }
        if let Some(ord) = ord_key_of(idx, r) {
            if let Some(btm) = cache.sorted.get_mut(&idx.name)
                && let Some(bucket) = btm.get_mut(&ord)
            {
                bucket.retain(|k| *k != row_key);
                if bucket.is_empty() {
                    btm.remove(&ord);
                }
            }
        }
        removed_any = true;
    }
    Some(removed_any)
}

/// 从指定目录加载落盘缓存并三重校验。`expected_seq` = 当前 storage seq；不一致 ⇒ 陈旧
/// ⇒ 删文件 ⇒ None。返回内存缓存（valid=true, epoch=0）。
/// 任何失败 ⇒ None（调用方走全扫）。
fn load_persisted_cache_from(
    dir: &std::path::Path,
    table: &str,
    expected_seq: u64,
) -> Option<TableIndexCache> {
    let path = idx_cache_path(dir, table);
    let buf = std::fs::read(&path).ok()?;
    if buf.len() < 8 {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let crc = u64::from_le_bytes(buf[..8].try_into().ok()?);
    let body = &buf[8..];
    if fnv64(body) != crc {
        let _ = std::fs::remove_file(&path); // 损坏/截断：清掉走重建
        return None;
    }
    let payload: PersistedCache = serde_json::from_slice(body).ok()?;
    // 三重校验：magic/版本 ∧ 身份(table) ∧ seq 匹配
    if payload.magic != IDX_CACHE_MAGIC || payload.version != IDX_CACHE_VERSION {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    if payload.table != table {
        let _ = std::fs::remove_file(&path); // 身份错配（hash 碰撞/挪用）：拒载
        return None;
    }
    if payload.seq != expected_seq {
        let _ = std::fs::remove_file(&path); // 版本错配：数据已变 ⇒ 陈旧 ⇒ 弃用重建
        return None;
    }
    let sorted: HashMap<String, std::collections::BTreeMap<OrdKeyTuple, Vec<i64>>> = payload
        .sorted
        .into_iter()
        .map(|(name, pairs)| {
            (
                name,
                pairs
                    .into_iter()
                    .collect::<std::collections::BTreeMap<OrdKeyTuple, Vec<i64>>>(),
            )
        })
        .collect();
    let included: HashMap<String, HashMap<i64, HashMap<String, Value>>> = payload
        .included
        .into_iter()
        .map(|(name, pairs)| {
            (
                name,
                pairs
                    .into_iter()
                    .collect::<HashMap<i64, HashMap<String, Value>>>(),
            )
        })
        .collect();
    Some(TableIndexCache {
        valid: true,
        epoch: 0,
        row_count: payload.row_count,
        maps: payload.maps,
        sorted,
        included,
    })
}

/// 删除指定目录下的落盘文件（mark_dirty / drop_table）。best-effort。
/// 快照与 delta 一并清（增量层依附快照存在）。
fn remove_persisted_cache_at(dir: &std::path::Path, table: &str) {
    let _ = std::fs::remove_file(idx_cache_path(dir, table));
    let _ = std::fs::remove_file(idx_delta_path(dir, table));
}

/// 落盘当前内存缓存（启用时）。原子写 tmp + rename；返回是否成功。
fn persist_cache(table: &str, cache: &TableIndexCache, seq: u64) -> bool {
    match idx_cache_dir() {
        Some(d) => persist_cache_to(&d, table, cache, seq),
        None => false,
    }
}

/// 加载落盘缓存并三重校验（启用时）；未开落盘 ⇒ None（调用方走全扫）。
fn load_persisted_cache(table: &str, expected_seq: u64) -> Option<TableIndexCache> {
    idx_cache_dir().and_then(|d| load_persisted_cache_from(&d, table, expected_seq))
}

/// 失效时删除落盘文件（mark_dirty / drop_table）。best-effort。
fn remove_persisted_cache(table: &str) {
    if let Some(dir) = idx_cache_dir() {
        remove_persisted_cache_at(&dir, table);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::transaction::{Transaction, TransactionStatus};
    use pks_common::value::CompactValue;
    use pks_storage::pax_backend::PaxBackend;
    use serde_json::json;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering as StdAtomicOrdering};

    // ── 测试基建 ────────────────────────────────────────────────────────────

    /// (status i64, ts i64) 两列键索引元数据。
    fn idx_meta(name: &str, table: &str, cols: &[&str]) -> IndexMeta {
        IndexMeta {
            name: name.into(),
            table: table.into(),
            keys: cols
                .iter()
                .map(|c| IndexKeyPart::Column(c.to_string()))
                .collect(),
            unique: false,
            include: vec![],
            predicate: None,
            using: None,
            with_options: HashMap::new(),
            concurrently: false,
        }
    }

    /// 表 (id, status, ts)，全部 I64。
    fn entity_with(table: &str, indexes: Vec<IndexMeta>) -> EntityDef {
        EntityDef {
            table_name: table.into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "ts".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            indexes: indexes.into_iter().map(|m| (m.name.clone(), m)).collect(),
            ..Default::default()
        }
    }

    /// 20 行数据：id=ts，status=1 → ts 1..10，status=2 → ts 11..20。
    /// 行数取 20 使 3 行命中 = 15%（cost gate 30% 之下）而 10 行命中 = 50%（之上）。
    fn insert_20_rows(storage: &Arc<dyn StorageBackend>, table: &str) {
        for ts in 1..=20i64 {
            let status = if ts <= 10 { 1 } else { 2 };
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(ts));
            v.insert("status".to_string(), json!(status));
            v.insert("ts".to_string(), json!(ts));
            storage.insert(table, ts, v).expect("insert");
        }
    }

    fn filters_of(pairs: Vec<(&str, Value)>) -> HashMap<String, Value> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    fn sorted_row_keys(rows: &Option<Vec<Row>>) -> Vec<i64> {
        rows.as_ref()
            .expect("应命中索引路径")
            .iter()
            .map(|r| r.key)
            .collect()
    }

    // ── OrdKeyTuple 全序性质 ───────────────────────────────────────────────

    #[test]
    fn ord_key_part_total_order_null_bool_num_str() {
        use std::cmp::Ordering;
        let null = OrdKeyPart::Null;
        let f = OrdKeyPart::Bool(false);
        let t = OrdKeyPart::Bool(true);
        let n1 = OrdKeyPart::Num(1.0);
        let n2 = OrdKeyPart::Num(2.0);
        let s_a = OrdKeyPart::Str("a".into());
        let s_b = OrdKeyPart::Str("b".into());
        // 跨类型：NULL < Bool < Num < Str
        assert_eq!(ord_part(&null, &f), Ordering::Less);
        assert_eq!(ord_part(&f, &t), Ordering::Less);
        assert_eq!(ord_part(&t, &n1), Ordering::Less);
        assert_eq!(ord_part(&n1, &n2), Ordering::Less);
        assert_eq!(ord_part(&n2, &s_a), Ordering::Less);
        assert_eq!(ord_part(&s_a, &s_b), Ordering::Less);
        // 反对称 / 自反
        assert_eq!(ord_part(&s_b, &n2), Ordering::Greater);
        assert_eq!(ord_part(&n1, &n1), Ordering::Equal);
    }

    #[test]
    fn ord_key_tuple_prefix_shorter_is_less() {
        use std::cmp::Ordering;
        let short = OrdKeyTuple(vec![OrdKeyPart::Num(1.0)]);
        let long = OrdKeyTuple(vec![OrdKeyPart::Num(1.0), OrdKeyPart::Str("x".into())]);
        assert_eq!(short.cmp(&long), Ordering::Less);
        assert_eq!(long.cmp(&short), Ordering::Greater);
        assert_eq!(short.cmp(&short), Ordering::Equal);
        // 复合键：首列定序，次列决胜
        let a = OrdKeyTuple(vec![OrdKeyPart::Num(1.0), OrdKeyPart::Num(2.0)]);
        let b = OrdKeyTuple(vec![OrdKeyPart::Num(1.0), OrdKeyPart::Num(3.0)]);
        assert_eq!(a.cmp(&b), Ordering::Less);
    }

    #[test]
    fn tuple_has_prefix_and_cartesian_parts() {
        let t = OrdKeyTuple(vec![OrdKeyPart::Num(1.0), OrdKeyPart::Num(5.0)]);
        let p_ok = vec![OrdKeyPart::Num(1.0)];
        let p_no = vec![OrdKeyPart::Num(2.0)];
        assert!(tuple_has_prefix(&t, &p_ok));
        assert!(!tuple_has_prefix(&t, &p_no));
        assert!(tuple_has_prefix(&t, &[]), "空前缀恒匹配");
        // 笛卡尔积：2 × 2
        let sets = vec![
            vec![OrdKeyPart::Num(1.0), OrdKeyPart::Num(2.0)],
            vec![OrdKeyPart::Str("a".into()), OrdKeyPart::Str("b".into())],
        ];
        assert_eq!(cartesian_parts(&sets).len(), 4);
        assert_eq!(cartesian_parts(&[]).len(), 1, "空集列表 = 单一空前缀");
    }

    // ── range_shape_of / numeric_bounds_of 纯函数 ──────────────────────────

    #[test]
    fn range_shape_prefix_eq_then_range() {
        let filters = filters_of(vec![
            ("status", json!(1)),
            ("ts", json!({"$gte": 2, "$lte": 4})),
        ]);
        let cols = vec!["status", "ts"];
        let (pos, sets) = range_shape_of(&cols, &filters).expect("形态应命中");
        assert_eq!(pos, 1);
        assert_eq!(sets, vec![vec![OrdKeyPart::Num(1.0)]]);
    }

    #[test]
    fn range_shape_rejects_prefix_only_and_skip_column() {
        // 部分前缀（status 等值、ts 无约束）→ 仍 None（跳列：前缀未耗尽全部
        // 键列且无范围列承接，BTreeMap 连续性只对完整前缀成立）
        let only_eq = filters_of(vec![("status", json!(1))]);
        assert!(range_shape_of(&["status", "ts"], &only_eq).is_none());
        // Phase 1b：全键等值（prefix-only）→ 命中，range_pos = 键列数
        let full_eq = filters_of(vec![("status", json!(1)), ("ts", json!(3))]);
        let (pos, sets) = range_shape_of(&["status", "ts"], &full_eq).expect("全键等值命中");
        assert_eq!(pos, 2, "range_pos = cols.len() 表示无范围列");
        assert_eq!(sets.len(), 2);
        // 跳列（status 等值、ts 无约束、extra 范围）→ None
        let skip = filters_of(vec![("status", json!(1)), ("extra", json!({"$gt": 5}))]);
        assert!(range_shape_of(&["status", "ts", "extra"], &skip).is_none());
        // $nin 断裂前缀 → None
        let nin = filters_of(vec![
            ("status", json!({"$nin": [1]})),
            ("ts", json!({"$gt": 5})),
        ]);
        assert!(range_shape_of(&["status", "ts"], &nin).is_none());
    }

    #[test]
    fn range_shape_single_column_pure_range() {
        let filters = filters_of(vec![("ts", json!({"$gt": 5}))]);
        let (pos, sets) = range_shape_of(&["ts"], &filters).expect("单列纯范围应命中");
        assert_eq!(pos, 0);
        assert!(sets.is_empty(), "空前缀");
    }

    #[test]
    fn numeric_bounds_closed_conservative_and_rejects() {
        // 闭区间保守：$gt 也收（严格性交复滤）
        let (lo, hi) = numeric_bounds_of(Some(&json!({"$gt": 1, "$lt": 5}))).expect("双界");
        assert_eq!((lo, hi), (1.0, 5.0));
        // 单侧界
        let (lo, _) = numeric_bounds_of(Some(&json!({"$gte": 2}))).expect("下界");
        assert_eq!(lo, 2.0);
        // 字符串界 → 放弃
        assert!(numeric_bounds_of(Some(&json!({"$gte": "abc"}))).is_none());
        assert!(numeric_bounds_of(Some(&json!({"$gte": "abc", "$lte": 5}))).is_none());
        // 矛盾区间 → 放弃
        assert!(numeric_bounds_of(Some(&json!({"$gte": 9, "$lte": 1}))).is_none());
        // 无范围键 → None
        assert!(numeric_bounds_of(Some(&json!({"$ne": 1}))).is_none());
        assert!(numeric_bounds_of(None).is_none());
    }

    // ── probe_range 端到端（BitcaskBackend 内存后端） ───────────────────────

    fn setup(
        table: &str,
        indexes: Vec<IndexMeta>,
    ) -> (SqlIndexStore, Arc<dyn StorageBackend>, EntityDef) {
        let storage: Arc<dyn StorageBackend> =
            Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        let entity = entity_with(table, indexes);
        storage.create_table(&entity).expect("create_table");
        insert_20_rows(&storage, table);
        (SqlIndexStore::new(), storage, entity)
    }

    #[test]
    fn probe_range_prefix_eq_and_range_hits() {
        let (store, storage, entity) = setup("t1", vec![idx_meta("i1", "t1", &["status", "ts"])]);
        // status=1 AND 2<=ts<=4 → id {2,3,4}（原始切分 3/20 = 15%，cost gate 之下）
        let rows = store
            .probe(
                "t1",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": 2, "$lte": 4}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![2, 3, 4]);
    }

    #[test]
    fn probe_range_strict_bounds_refined_by_filter_rows() {
        let (store, storage, entity) = setup("t2", vec![idx_meta("i1", "t2", &["status", "ts"])]);
        // 切分闭区间保守收 [2,5]（4/20 = 20%），$gt/$lt 严格性由 filter_rows 精确化 → {3,4}
        let rows = store
            .probe(
                "t2",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gt": 2, "$lt": 5}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![3, 4]);
    }

    #[test]
    fn probe_range_in_prefix_multi_subspace() {
        let (store, storage, entity) = setup("t3", vec![idx_meta("i1", "t3", &["status", "ts"])]);
        // status IN (1,2) AND ts<=3 → {1,2,3}（status=2 子空间无低 ts 行，空切分）
        let rows = store
            .probe(
                "t3",
                &filters_of(vec![
                    ("status", json!({"$in": [1, 2]})),
                    ("ts", json!({"$lte": 3})),
                ]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![1, 2, 3]);
    }

    #[test]
    fn probe_range_single_column_pure_range() {
        let (store, storage, entity) = setup("t4", vec![idx_meta("its", "t4", &["ts"])]);
        // ts>=18 → 3/20 = 15% → 命中 {18,19,20}
        let rows = store
            .probe(
                "t4",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![18, 19, 20]);
        // ts>18 → 严格性复滤后 {19,20}
        let rows = store
            .probe(
                "t4",
                &filters_of(vec![("ts", json!({"$gt": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![19, 20]);
    }

    #[test]
    fn probe_range_falls_back_on_prefix_only_and_bad_bounds() {
        let (store, storage, entity) = setup("t5", vec![idx_meta("i1", "t5", &["status", "ts"])]);
        // 部分前缀（status 等值、ts 无约束）→ 跳列不命中，哈希面缺 ts 也不命中 → None
        let out = store
            .probe("t5", &filters_of(vec![("status", json!(1))]), &storage, &entity)
            .expect("probe");
        assert!(out.is_none(), "部分前缀（键列不全）仍回退全扫（Phase 1b 仅收全键等值）");
        // Phase 1b：全键等值（status=1 AND ts=3）→ 有序面前缀闭区间命中 {3}
        let rows = store
            .probe(
                "t5",
                &filters_of(vec![("status", json!(1)), ("ts", json!(3))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![3], "全键等值经有序面命中");
        // 字符串界 → 放弃范围路径 → None
        let out = store
            .probe(
                "t5",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": "abc"}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert!(out.is_none(), "非数值界应整体放弃");
    }

    /// Phase 1b：prefix-only 端到端——IN 前缀组合 + 单列索引等值点查。
    #[test]
    fn probe_range_prefix_only_in_and_single_column() {
        let (store, storage, entity) = setup("t5b", vec![idx_meta("i1", "t5b", &["status", "ts"])]);
        // status IN (1,2) AND ts=15 → {15}（两个前缀子空间，各自等值点）
        let rows = store
            .probe(
                "t5b",
                &filters_of(vec![("status", json!({"$in": [1, 2]})), ("ts", json!(15))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![15], "IN 前缀 + 等值末列命中");
        // 全键 IN × IN：status IN (1,2) AND ts IN (15,17) → {15,17}
        let rows = store
            .probe(
                "t5b",
                &filters_of(vec![
                    ("status", json!({"$in": [1, 2]})),
                    ("ts", json!({"$in": [15, 17]})),
                ]),
                &storage,
                &entity,
            )
            .expect("probe");
        let mut ids = sorted_row_keys(&rows);
        ids.sort_unstable();
        assert_eq!(ids, vec![15, 17], "全键 IN 笛卡尔组合命中");

        // 单列索引等值点查（传统哈希面形态）现在也能走有序面
        let (s2, st2, e2) = setup("t5c", vec![idx_meta("i_ts", "t5c", &["ts"])]);
        let rows = s2
            .probe("t5c", &filters_of(vec![("ts", json!(7))]), &st2, &e2)
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![7], "单列等值点查经有序面命中");
    }

    #[test]
    fn probe_range_cost_gate_rejects_wide_hits() {
        let (store, storage, entity) = setup("t6", vec![idx_meta("i1", "t6", &["status", "ts"])]);
        // status=1 原始切分 10/20 = 50% > 30% → cost gate 拒绝 → None
        let out = store
            .probe(
                "t6",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": 1, "$lte": 10}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert!(out.is_none(), "命中面过宽应回退全扫");
        // 收窄到 3/20 = 15% → 命中
        let rows = store
            .probe(
                "t6",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": 2, "$lte": 4}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![2, 3, 4]);
    }

    #[test]
    fn probe_range_skips_null_key_rows_correctly() {
        let (store, storage, entity) = setup("t7", vec![idx_meta("i1", "t7", &["status", "ts"])]);
        // 补一行 ts=NULL：不入有序面；查询 2<=ts<=4 不应包含它（null 不满足范围）
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(99));
        v.insert("status".to_string(), json!(1));
        v.insert("ts".to_string(), Value::Null);
        storage.insert("t7", 99, v).expect("insert null row");
        store.mark_dirty("t7"); // 模拟 dispatch 写后失效
        let rows = store
            .probe(
                "t7",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": 2, "$lte": 4}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![2, 3, 4]);
    }

    #[test]
    fn mark_dirty_then_rebuild_sees_new_rows() {
        let (store, storage, entity) = setup("t8", vec![idx_meta("its", "t8", &["ts"])]);
        // 首查建缓存
        let rows = store
            .probe(
                "t8",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![18, 19, 20]);
        // 写 + 失效（模拟 dispatch_entry 写后置位）
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(21));
        v.insert("status".to_string(), json!(1));
        v.insert("ts".to_string(), json!(99));
        storage.insert("t8", 21, v).expect("insert");
        store.mark_dirty("t8");
        // 重建后新行可见（4/21 = 19%，cost gate 之下）
        let rows = store
            .probe(
                "t8",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![18, 19, 20, 21]);
    }

    // ── epoch 栅栏 ──────────────────────────────────────────────────────────

    /// 委托 BitcaskBackend 的包装后端：`armed` 置位时下一次 scan 触发
    /// 「扫描中途并发写」（mark_dirty = bump 纪元 + remove），确定性复现
    /// 「build 扫描期间发生写 → remove 被随后的 insert 覆盖」的交错窗口。
    struct ScanRaceBackend {
        inner: pks_bitcask::bitcask_backend::BitcaskBackend,
        store: Arc<SqlIndexStore>,
        armed: AtomicBool,
    }

    impl StorageBackend for ScanRaceBackend {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _path: &Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
            self.inner.create_table(entity)
        }
        fn drop_table(&self, table: &str) -> PksResult<()> {
            self.inner.drop_table(table)
        }
        fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
            self.inner.insert_binary(table, key, values)
        }
        fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
            self.inner.get_raw(table, key)
        }
        fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
            self.inner.get(table, key)
        }
        fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
            self.inner.update_binary(table, key, updates)
        }
        fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
            self.inner.update(table, key, values)
        }
        fn update_atomic(
            &self,
            table: &str,
            key: i64,
            atomic: &HashMap<String, Value>,
        ) -> PksResult<()> {
            self.inner.update_atomic(table, key, atomic)
        }
        fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
            self.inner.delete_binary(table, key)
        }
        fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
            let rows = self.inner.scan(table)?;
            if self.armed.swap(false, StdAtomicOrdering::SeqCst) {
                // 扫描期间并发写落盘：dispatch 语义 = mark_dirty（bump 纪元 + remove）
                self.store.mark_dirty(table);
            }
            Ok(rows)
        }
        fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            self.inner.scan_raw(table)
        }
        fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
            self.inner.scan_projected(table, fields)
        }
        fn scan_filtered(
            &self,
            table: &str,
            filters: &HashMap<String, Value>,
        ) -> PksResult<Vec<Row>> {
            self.inner.scan_filtered(table, filters)
        }
        fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
            self.inner.scan_range(table, start, end)
        }
        fn count(&self, table: &str) -> PksResult<u64> {
            self.inner.count(table)
        }
        fn flush(&self) -> PksResult<()> {
            self.inner.flush()
        }
        fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
            self.inner.begin(txn_id)
        }
        fn commit(&self, txn_id: &str) -> PksResult<()> {
            self.inner.commit(txn_id)
        }
        fn rollback(&self, txn_id: &str) -> PksResult<()> {
            self.inner.rollback(txn_id)
        }
    }

    #[test]
    fn epoch_fence_discards_cache_built_over_concurrent_write() {
        let table = "t9";
        let storage: Arc<dyn StorageBackend> =
            Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        let entity = entity_with(table, vec![idx_meta("its", table, &["ts"])]);
        storage.create_table(&entity).expect("create_table");
        insert_20_rows(&storage, table);
        let store = Arc::new(SqlIndexStore::new());
        let racing: Arc<dyn StorageBackend> = Arc::new(ScanRaceBackend {
            inner: pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
            store: Arc::clone(&store),
            armed: AtomicBool::new(true),
        });

        // 正常建一次缓存（纪元对齐）
        let rows = store
            .probe(
                table,
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![18, 19, 20]);
        let e0 = store.current_epoch(table);
        {
            let c = store.caches.get(table).expect("cache installed");
            assert!(c.valid && c.epoch == e0, "装机后纪元应与当前一致");
        }

        // 使缓存失效，迫使下一次 probe 走 build（竞态注入点在 build 的 scan 内）
        store.mark_dirty(table);
        // 竞态场景：scan 中途 mark_dirty（remove + bump）
        // ——旧代码下随后的 insert(valid=true) 会覆盖脏信号装入陈旧缓存；
        //   新代码下 build 收尾复核纪元发现前进 → 弃装。
        let out = store
            .probe(
                table,
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &racing,
                &entity,
            )
            .expect("probe");
        assert!(out.is_none(), "栅栏触发后本次探测应回退（缓存未装机）");
        assert!(
            store.caches.get(table).is_none(),
            "纪元前进的构建结果不得装机（陈旧快照不得覆盖脏信号）"
        );

        // 无竞态的下一次 probe 正常重建并命中
        let rows = store
            .probe(
                table,
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(sorted_row_keys(&rows), vec![18, 19, 20]);
    }

    #[test]
    fn probe_rejects_stale_epoch_cache_installed_manually() {
        // 使用侧防线：手动推进纪元（等价于竞态残余：装机时错过 remove 的陈旧缓存），
        // probe 必须拒绝使用并重建。
        let (store, storage, entity) = setup("t10", vec![idx_meta("its", "t10", &["ts"])]);
        store
            .probe(
                "t10",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        store.bump_epoch("t10"); // 纪元前进（模拟错过 remove 的陈旧装机）
        {
            let c = store.caches.get("t10").expect("cache");
            assert!(c.epoch != store.current_epoch("t10"), "前置：缓存纪元应过期");
        }
        let rows = store
            .probe(
                "t10",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        assert_eq!(
            sorted_row_keys(&rows),
            vec![18, 19, 20],
            "过期缓存不得影响结果"
        );
        {
            let c = store.caches.get("t10").expect("rebuilt cache");
            assert_eq!(c.epoch, store.current_epoch("t10"), "重建后纪元应重新对齐");
        }
    }

    // ── Phase 2：增量维护（ledger 兑现） ────────────────────────────────────

    fn v3(id: i64, status: i64, ts: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("id".to_string(), json!(id)),
            ("status".to_string(), json!(status)),
            ("ts".to_string(), json!(ts)),
        ])
    }

    /// 增量对拍金标准：任意账目序列（Insert/Delete/Update 混合）经 ensure_cache_current
    /// 兑现后的缓存，必须与「丢弃缓存全量重建」完全一致（哈希面 + 有序面 + row_count）。
    #[test]
    fn incremental_replay_equals_full_rebuild() {
        let (store, storage, entity) = setup("t_inc1", vec![idx_meta("i1", "t_inc1", &["status", "ts"])]);
        // 首查建缓存（status=2 前缀 + ts>=18：命中 {18,19,20}，3/20=15% 过 cost gate）
        let rows = store
            .probe(
                "t_inc1",
                &filters_of(vec![("status", json!(2)), ("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        let mut ids0 = sorted_row_keys(&rows);
        ids0.sort_unstable();
        assert_eq!(ids0, vec![18, 19, 20]);

        // 账目序列（契约：先落盘后记账——record_write 的账目必须与存储一致，
        // 否则复滤会按存储真值纠正）：Insert + Update（改键列）+ Delete + Insert（复用被删 key）
        storage.insert("t_inc1", 21, v3(21, 2, 99)).expect("persist");
        store.record_write("t_inc1", &entity, 21, None, Some(&v3(21, 2, 99)));          // Insert
        storage.insert("t_inc1", 21, v3(21, 1, 5)).expect("persist");
        store.record_write("t_inc1", &entity, 21, Some(&v3(21, 2, 99)), Some(&v3(21, 1, 5))); // Update 改键列
        storage.delete("t_inc1", 3).expect("persist");
        store.record_write("t_inc1", &entity, 3, Some(&v3(3, 1, 3)), None);              // Delete
        storage.insert("t_inc1", 3, v3(3, 2, 77)).expect("persist");
        store.record_write("t_inc1", &entity, 3, None, Some(&v3(3, 2, 77)));            // Insert 复用被删 key

        // 增量兑现后查询：status=2 AND ts>=18 → {18,19,20,3}（21 已改 status=1 摘出，3→status=2/ts=77 加入）
        let rows = store
            .probe(
                "t_inc1",
                &filters_of(vec![("status", json!(2)), ("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        let mut ids = sorted_row_keys(&rows);
        ids.sort_unstable();
        assert_eq!(ids, vec![3, 18, 19, 20], "Update 摘旧加新 + Delete + Insert 复用 key");

        // 对拍：同一存储上全新 store 全量重建，两者键桶必须一致。
        let fresh = SqlIndexStore::new();
        let _ = fresh
            .probe(
                "t_inc1",
                &filters_of(vec![("status", json!(2)), ("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        let (inc_cache, fresh_cache) = (
            store.caches.get("t_inc1").expect("inc cache"),
            fresh.caches.get("t_inc1").expect("fresh cache"),
        );
        // row_count 一致（20 基础 +2 -1 +... 净 +1 = 21）
        assert_eq!(inc_cache.row_count, fresh_cache.row_count);
        // 哈希面键桶集合一致（按 key 排序后逐桶比对行键集合）
        let inc_map = inc_cache.maps.get("i1").expect("hash face");
        let fresh_map = fresh_cache.maps.get("i1").expect("hash face");
        let mut inc_keys: Vec<_> = inc_map.iter().collect();
        let mut fresh_keys: Vec<_> = fresh_map.iter().collect();
        inc_keys.sort_by(|a, b| a.0.cmp(b.0));
        fresh_keys.sort_by(|a, b| a.0.cmp(b.0));
        let normalize = |v: &Vec<i64>| {
            let mut s = v.clone();
            s.sort_unstable();
            s
        };
        assert_eq!(
            inc_keys
                .iter()
                .map(|(k, v)| (k.clone(), normalize(v)))
                .collect::<Vec<_>>(),
            fresh_keys
                .iter()
                .map(|(k, v)| (k.clone(), normalize(v)))
                .collect::<Vec<_>>(),
            "增量兑现后的哈希面必须与全量重建一致"
        );
        // 有序面同样对拍
        let inc_sorted = inc_cache.sorted.get("i1").expect("sorted face");
        let fresh_sorted = fresh_cache.sorted.get("i1").expect("sorted face");
        assert_eq!(
            inc_sorted
                .iter()
                .map(|(k, v)| (format!("{:?}", k), normalize(v)))
                .collect::<Vec<_>>(),
            fresh_sorted
                .iter()
                .map(|(k, v)| (format!("{:?}", k), normalize(v)))
                .collect::<Vec<_>>(),
            "增量兑现后的有序面必须与全量重建一致"
        );
        // 账本已清空
        assert!(
            store.ledgers.get("t_inc1").map(|l| l.is_empty()).unwrap_or(true),
            "兑现后账本应清空"
        );
    }

    /// mark_dirty 优先于增量：显式失效后账本被清、缓存被移除。
    #[test]
    fn mark_dirty_clears_ledger_and_cache() {
        let (store, storage, entity) = setup("t_inc2", vec![idx_meta("i1", "t_inc2", &["status", "ts"])]);
        store
            .probe(
                "t_inc2",
                &filters_of(vec![("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        store.record_write("t_inc2", &entity, 21, None, Some(&v3(21, 2, 99)));
        store.mark_dirty("t_inc2");
        assert!(store.caches.get("t_inc2").is_none(), "缓存应移除");
        assert!(
            store.ledgers.get("t_inc2").map(|l| l.is_empty()).unwrap_or(true),
            "账本应清空"
        );
    }

    /// ledger 兑现期间的并发失效（纪元前进）：整体放弃增量、probe 回退、缓存不半新半旧。
    #[test]
    fn ledger_replay_aborts_on_epoch_advance() {
        let (store, storage, entity) = setup("t_inc3", vec![idx_meta("i1", "t_inc3", &["status", "ts"])]);
        store
            .probe(
                "t_inc3",
                &filters_of(vec![("status", json!(2)), ("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        // 记账后手工 bump 纪元（模拟兑现窗口内并发写失败兜底触发 mark_dirty 路径的前半）
        store.record_write("t_inc3", &entity, 21, None, Some(&v3(21, 2, 99)));
        store.bump_epoch("t_inc3");
        // 不 remove 缓存（纯纪元前进）：probe 必须判定陈旧 → 全量重建后正确
        let rows = store
            .probe(
                "t_inc3",
                &filters_of(vec![("status", json!(2)), ("ts", json!({"$gte": 18}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        // 重建自 storage（账目 21 从未落盘）→ {18,19,20}，不含 21
        let mut ids = sorted_row_keys(&rows);
        ids.sort_unstable();
        assert_eq!(ids, vec![18, 19, 20], "纪元前进后按存储真值重建，不残留账目 21");
    }

    /// enforce_unique 缓存化：记账兑现后键桶点查正确判重（批内 + 既有行），
    /// 且不触发全表扫（行为等价性由结果断言承载）。
    #[test]
    fn enforce_unique_uses_incremental_cache() {
        let mut u_meta = idx_meta("u1", "t_inc4", &["status"]);
        u_meta.unique = true;
        let (store, storage, entity) = setup("t_inc4", vec![u_meta]);
        // 触发建缓存（任意可用查询形态）
        store
            .probe(
                "t_inc4",
                &filters_of(vec![("status", json!(1)), ("ts", json!({"$gte": 2, "$lte": 4}))]),
                &storage,
                &entity,
            )
            .expect("probe");
        // 既有行 status=1 → 撞键
        assert!(
            store
                .enforce_unique("t_inc4", &entity.indexes["u1"], &storage, &entity, &v3(50, 1, 0), None)
                .expect("enforce"),
            "status=1 已存在（10 行），应判撞键"
        );
        // status=7 不存在 → 不撞
        assert!(
            !store
                .enforce_unique("t_inc4", &entity.indexes["u1"], &storage, &entity, &v3(51, 7, 0), None)
                .expect("enforce"),
            "status=7 无既有行，不撞"
        );
        // 记账 Insert status=7 落盘前账目 → enforce_unique 强制兑现后应判撞
        store.record_write("t_inc4", &entity, 51, None, Some(&v3(51, 7, 0)));
        assert!(
            store
                .enforce_unique("t_inc4", &entity.indexes["u1"], &storage, &entity, &v3(52, 7, 0), None)
                .expect("enforce"),
            "账目中的 status=7 必须计入判重（兑现后键桶点查）"
        );
        // 排除自身：UPDATE 自身不变键 → 不撞
        assert!(
            !store
                .enforce_unique("t_inc4", &entity.indexes["u1"], &storage, &entity, &v3(51, 7, 0), Some(51))
                .expect("enforce"),
            "排除自身行键后不撞"
        );
    }

    /// index-only 覆盖索引：命中覆盖索引且请求列 ⊆ 覆盖列时，直接从内存索引合成 Row，
    /// 绕开 storage.get 拼行——以 `field_names` 列数作为「走 index-only 还是回存储」的
    /// 判别锚点（storage.get 返回全表列，index-only 只返回覆盖列）。
    #[test]
    fn probe_projected_index_only_synthesizes_covered_columns() {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let table = "t_io";
        let storage: Arc<dyn StorageBackend> =
            Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        // 表 (id, status, ts, note)；索引 (status, ts) INCLUDE (note)
        let entity = EntityDef {
            table_name: table.into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "status".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "ts".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "note".into(), field_type: FieldType::String, ..Default::default() },
            ],
            indexes: {
                let mut m = std::collections::HashMap::new();
                let meta = IndexMeta {
                    name: "i_io".into(),
                    table: table.into(),
                    keys: vec![IndexKeyPart::Column("status".into()), IndexKeyPart::Column("ts".into())],
                    unique: false,
                    include: vec!["note".into()],
                    predicate: None,
                    using: None,
                    with_options: HashMap::new(),
                    concurrently: false,
                };
                m.insert(meta.name.clone(), meta);
                m
            },
            ..Default::default()
        };
        storage.create_table(&entity).expect("create_table");
        // 20 行：id=ts，status=1 → ts 1..10，status=2 → ts 11..20，note="n{ts}"
        for ts in 1..=20i64 {
            let status = if ts <= 10 { 1 } else { 2 };
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(ts));
            v.insert("status".to_string(), json!(status));
            v.insert("ts".to_string(), json!(ts));
            v.insert("note".to_string(), json!(format!("n{}", ts)));
            storage.insert(table, ts, v).expect("insert");
        }

        let store = SqlIndexStore::new();
        // 覆盖查询：status=1 AND ts=3，投影 {status, ts, note}（均为覆盖列）→ index-only
        let req_cols: HashSet<String> =
            ["status", "ts", "note"].iter().map(|s| s.to_string()).collect();
        let rows = store
            .probe_projected(
                table,
                &filters_of(vec![("status", json!(1)), ("ts", json!(3))]),
                &storage,
                &entity,
                Some(&req_cols),
            )
            .expect("probe_projected")
            .expect("应命中覆盖索引");
        assert_eq!(rows.len(), 1, "status=1 AND ts=3 命中 1 行");
        let r = &rows[0];
        // index-only 合成：field_names 仅含覆盖列（3 个），不全表列（4 个）——证明绕开 storage.get
        assert_eq!(r.field_names.len(), 3, "index-only 只含覆盖列，不回存储拼全行");
        let mut names = r.field_names.iter().cloned().collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, vec!["note", "status", "ts"]);
        let get = |r: &Row, c: &str| {
            r.field_names
                .iter()
                .position(|n| n == c)
                .map(|p| r.values[p].to_json_value())
        };
        assert_eq!(get(r, "status"), Some(json!(1)));
        assert_eq!(get(r, "ts"), Some(json!(3)));
        assert_eq!(get(r, "note"), Some(json!("n3")));

        // 反向：请求列含非覆盖列（id 不在索引覆盖集）→ 回退 storage.get，field_names 为全表列
        let req_all: HashSet<String> =
            ["status", "ts", "id"].iter().map(|s| s.to_string()).collect();
        let rows_all = store
            .probe_projected(
                table,
                &filters_of(vec![("status", json!(1)), ("ts", json!(3))]),
                &storage,
                &entity,
                Some(&req_all),
            )
            .expect("probe_projected")
            .expect("应命中");
        assert_eq!(rows_all.len(), 1);
        assert_eq!(rows_all[0].field_names.len(), 4, "含非覆盖列 → 回退全行");
    }

    // ── plan ③：索引缓存落盘 / 三重校验（显式目录，完全隔离） ────────────────

    /// 唯一临时目录（每调用一个，避免并行测试互相污染）。
    fn temp_idx_dir() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let p = std::env::temp_dir()
            .join(format!("pks_idxcache_{}_{}", std::process::id(), n));
        let _ = std::fs::create_dir_all(&p);
        p
    }

    /// 代表性内存缓存（maps / sorted / included 三件套都填，便于校验原样恢复）。
    fn sample_cache() -> TableIndexCache {
        let mut maps: HashMap<String, HashMap<String, Vec<i64>>> = HashMap::new();
        maps.insert(
            "i1".to_string(),
            HashMap::from([("1\u{1f}3".to_string(), vec![1, 2])]),
        );
        let mut sorted: HashMap<String, std::collections::BTreeMap<OrdKeyTuple, Vec<i64>>> =
            HashMap::new();
        let mut btm = std::collections::BTreeMap::new();
        btm.insert(OrdKeyTuple(vec![OrdKeyPart::Num(1.0)]), vec![1]);
        sorted.insert("i1".to_string(), btm);
        let mut included: HashMap<String, HashMap<i64, HashMap<String, Value>>> = HashMap::new();
        included.insert(
            "i1".to_string(),
            HashMap::from([(
                1i64,
                HashMap::from([
                    ("status".to_string(), json!(1)),
                    ("ts".to_string(), json!(3)),
                    ("note".to_string(), json!("n3")),
                ]),
            )]),
        );
        TableIndexCache {
            valid: true,
            epoch: 0,
            row_count: 2,
            maps,
            sorted,
            included,
        }
    }


    /// 增量持久化（plan61 P0.1 剩余半步，2026-10-08）：写路径 delta 追加
    /// 替代全量重写——语义锁死三件事：
    /// 1. 稳态写后**盘上快照不重写**（delta 追加了条目，快照仍旧 10 行）；
    /// 2. 加载 = 快照 + delta 重放（含新行）；
    /// 3. delta 超帽 ⇒ 全量快照收敛 + delta 清空。
    #[test]
    fn delta_log_appends_instead_of_full_rewrite() {
        let dir_db = temp_idx_dir();
        let dir_idx = temp_idx_dir();
        unsafe { std::env::set_var("PKS_INDEX_CACHE_DIR", &dir_idx); }
        let (backend, entity) = persistent_backend(&dir_db, "t_dl", 1..=10);
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        build_and_persist_snapshot(&dir_db, &dir_idx, "t_dl", &entity, &storage, &store);
        let f1 = HashMap::from([("status".to_string(), json!(1))]);

        // 稳态写 + 查询兑现 ×3：delta 追加 3 行、快照不重写（仍旧 10 行）
        for i in 11..=13i64 {
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(i));
            v.insert("status".to_string(), json!(1));
            v.insert("ts".to_string(), json!(i));
            storage.insert("t_dl", i, v.clone()).expect("insert");
            store.record_write("t_dl", &entity, i, None, Some(&v));
            let _ = store.probe("t_dl", &f1, &storage, &entity).expect("probe ok");
        }
        assert_eq!(delta_len(&dir_idx, "t_dl"), 3, "三次兑现应追加 3 条 delta");
        let loaded = load_persisted_cache_from(&dir_idx, "t_dl", 0).expect("旧快照可加载");
        let bucket_old = loaded
            .maps
            .get("i_status")
            .and_then(|m| m.get("1"))
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(bucket_old, 10, "盘上快照应仍是旧 10 行（未被全量重写）");

        // 加载 = 快照 + delta 重放 ⇒ 含全部 13 行
        let mut with_delta = load_persisted_cache_from(&dir_idx, "t_dl", 0).expect("快照可加载");
        let replayed = replay_delta_into(&dir_idx, "t_dl", &mut with_delta, &entity);
        assert_eq!(replayed, 3, "应重放 3 条 delta");
        let bucket_all = with_delta
            .maps
            .get("i_status")
            .and_then(|m| m.get("1"))
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(bucket_all, 13, "快照+delta 应含全部 13 行");

        // 超帽收敛：手工灌满 delta ⇒ 下次兑现触发全量快照 + 清 delta
        let fat: Vec<LedgerEntry> = (0..DELTA_COMPACT_CAP as i64)
            .map(|i| LedgerEntry {
                row_key: 10_000 + i,
                old_values: None,
                new_values: Some(HashMap::from([
                    ("id".to_string(), json!(10_000 + i)),
                    ("status".to_string(), json!(9)),
                    ("ts".to_string(), json!(10_000 + i)),
                ])),
            })
            .collect();
        append_delta(&dir_idx, "t_dl", &fat);
        assert!(delta_len(&dir_idx, "t_dl") >= DELTA_COMPACT_CAP, "灌满 delta 帽");
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(14));
        v.insert("status".to_string(), json!(1));
        v.insert("ts".to_string(), json!(14));
        storage.insert("t_dl", 14, v.clone()).expect("insert");
        store.record_write("t_dl", &entity, 14, None, Some(&v));
        let _ = store.probe("t_dl", &f1, &storage, &entity).expect("probe ok");
        assert!(
            !idx_delta_path(&dir_idx, "t_dl").exists(),
            "超帽兑现后 delta 应被全量快照收敛清空"
        );
        let reloaded = load_persisted_cache_from(&dir_idx, "t_dl", 0).expect("收敛后快照可加载");
        let bucket_new = reloaded
            .maps
            .get("i_status")
            .and_then(|m| m.get("1"))
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(bucket_new, 14, "收敛快照应含全部 14 行真实键");
        drop(storage);
        let _ = std::fs::remove_dir_all(&dir_db);
        let _ = std::fs::remove_dir_all(&dir_idx);
    }

    /// delta 撕裂尾纪律：坏行停止该处、已重放部分有效（加载后对账兜底）。
    #[test]
    fn delta_torn_tail_stops_replay() {
        let dir = temp_idx_dir();
        let entity = entity_with("t_torn", vec![idx_meta("i_s", "t_torn", &["status"])]);
        // shard 目录须存在（append_delta 的孤儿守卫看 shard）；无快照文件也行
        std::fs::create_dir_all(idx_cache_shard(&dir, "t_torn")).unwrap();
        let path = idx_delta_path(&dir, "t_torn");
        // 首行完整、次行撕裂（半个 JSON）、第三行完整（应不被重放）
        std::fs::write(
            &path,
            "{\"row_key\":1,\"old_values\":null,\"new_values\":{\"status\":1}}\n{\"row_key\":2,\"new\":\n{\"row_key\":3,\"old_values\":null,\"new_values\":{\"status\":3}}\n",
        )
        .unwrap();
        let mut c = TableIndexCache::default();
        let n = replay_delta_into(&dir, "t_torn", &mut c, &entity);
        assert_eq!(n, 1, "坏行应截断重放（只重放首行，n={n}）");
        let bucket = c
            .maps
            .get("i_s")
            .and_then(|m| m.get("1"))
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(bucket, 1, "已重放部分应有效");
    }

    /// delta 依附快照：快照不存在（未落盘 shard 缺失）时 append_delta 静默
    /// 跳过，不孤儿生长 delta 文件。
    #[test]
    fn delta_no_orphan_without_snapshot() {
        let dir = temp_idx_dir();
        let e = LedgerEntry {
            row_key: 1,
            old_values: None,
            new_values: Some(HashMap::from([("status".to_string(), json!(1))])),
        };
        append_delta(&dir, "t_orp", &[e]);
        assert!(
            !idx_delta_path(&dir, "t_orp").exists(),
            "无快照时不应孤儿生长 delta"
        );
    }

    #[test]
    fn idx_cache_roundtrip_and_triple_validation() {
        let dir = temp_idx_dir();
        let cache = sample_cache();
        // 落盘（seq=10）
        assert!(persist_cache_to(&dir, "t_x", &cache, 10), "落盘应成功");

        // 三重校验通过：seq 匹配 ⇒ 加载成功，数据完整
        let loaded = load_persisted_cache_from(&dir, "t_x", 10).expect("应加载成功");
        assert_eq!(loaded.row_count, 2);
        assert_eq!(loaded.maps, cache.maps, "maps 应原样恢复");
        assert_eq!(loaded.sorted, cache.sorted, "sorted 应原样恢复");
        assert_eq!(loaded.included, cache.included, "included 应原样恢复");

        // 版本错配（数据已变，seq != 10）⇒ 陈旧 ⇒ 拒载（防脏索引带病服役）
        assert!(
            load_persisted_cache_from(&dir, "t_x", 11).is_none(),
            "seq 错配须拒载（防陈旧）"
        );
        // 身份错配（用别的表名加载同一文件）⇒ 拒载（文件已被上一行 seq 错配删除，
        // 此处加载不存在的文件同样返回 None，验证身份校验路径不 panic）
        assert!(
            load_persisted_cache_from(&dir, "t_other", 10).is_none(),
            "身份错配须拒载"
        );
        // 重新落盘，准备校验和篡改测试（seq/身份拒绝会删文件，须重建）
        assert!(persist_cache_to(&dir, "t_x", &cache, 10), "重落盘应成功");
        // 校验和失败（篡改文件末字节）⇒ 拒载
        let p = idx_cache_path(&dir, "t_x");
        let mut bytes = std::fs::read(&p).unwrap();
        *bytes.last_mut().unwrap() ^= 0xFF;
        std::fs::write(&p, &bytes).unwrap();
        assert!(
            load_persisted_cache_from(&dir, "t_x", 10).is_none(),
            "损坏文件须拒载"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idx_cache_disabled_when_dir_unset() {
        // 未设 PKS_INDEX_CACHE_DIR ⇒ 包装函数静默不落盘/不加载（零行为变更）。
        let cache = sample_cache();
        assert!(!persist_cache("t_nodir", &cache, 10));
        assert!(load_persisted_cache("t_nodir", 10).is_none());
    }

    #[test]
    fn idx_cache_remove_on_invalidate() {
        // 失效删除：落盘后 remove_persisted_cache_at 应使文件消失。
        let dir = temp_idx_dir();
        let cache = sample_cache();
        assert!(persist_cache_to(&dir, "t_r", &cache, 10));
        assert!(idx_cache_path(&dir, "t_r").exists(), "落盘后文件应存在");
        remove_persisted_cache_at(&dir, "t_r");
        assert!(!idx_cache_path(&dir, "t_r").exists(), "失效后文件应删除");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── plan61 P0.1：落盘缓存加载 + WAL/热区恢复对账（权威化） ────────────────
    //
    // 真实 PaxBackend（WAL 开）+ 真实重启（drop → new_with_wal 同目录重开）。
    // 快照/对账用 dir-explicit 函数直调（不经 env 门控——env::set_var 在
    // edition 2024 为 unsafe 且进程全局，会污染并行测试）。

    /// 持久 backend（WAL 开）+ 建表 + 写行（id=ts，status 1→ts≤10 / 2→其余，
    /// 与 entity_with 布局一致）。
    fn persistent_backend(
        dir: &Path,
        table: &str,
        rows: std::ops::RangeInclusive<i64>,
    ) -> (PaxBackend, EntityDef) {
        let entity = entity_with(table, vec![idx_meta("i_status", table, &["status"])]);
        let backend = PaxBackend::new_with_wal(dir).expect("persistent backend");
        backend.create_table(&entity).expect("create_table");
        for ts in rows {
            let status = if ts <= 10 { 1 } else { 2 };
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(ts));
            v.insert("status".to_string(), json!(status));
            v.insert("ts".to_string(), json!(ts));
            backend.insert(table, ts, v).expect("insert");
        }
        (backend, entity)
    }

    /// 测试脚手架：快照构建（probe 驱动 build + dir-explicit 落盘 @seq=0）。
    /// 返回 store（缓存已装机）与 storage 句柄。
    fn build_and_persist_snapshot(
        dir_db: &Path,
        dir_idx: &Path,
        table: &str,
        entity: &EntityDef,
        storage: &Arc<dyn StorageBackend>,
        store: &SqlIndexStore,
    ) {
        let filters = HashMap::from([("status".to_string(), json!(1))]);
        let rows = store
            .probe(table, &filters, storage, entity)
            .expect("probe ok")
            .expect("build 命中");
        assert_eq!(rows.len(), 10, "status=1 基线 10 行");
        // build 后缓存装机（epoch=0）；显式落盘 @seq=0（bitcask 路由，pax 从未 flush）
        let cache = store.caches.get(table).expect("build 后缓存应在");
        assert!(persist_cache_to(dir_idx, table, &cache, 0), "快照落盘应成功");
    }

    /// 对账后装载：load（seq 门）→ correct → 手工装机（模拟 ensure_cache_current
    /// 的加载分支，绕开 env 门控）。返回 (store, storage)。
    fn reload_with_correction(
        dir_db: &Path,
        dir_idx: &Path,
        table: &str,
        entity: &EntityDef,
    ) -> (SqlIndexStore, Arc<dyn StorageBackend>) {
        let backend = PaxBackend::open_path(dir_db).expect("reopen");
        // 忠实重启：open_path = schema 装载 + .pax 加载 + pax.wal 回放三合一
        //（裸 new_with_wal 不回放 WAL 且 tables 空，pax 侧数据不可见，对账会把
        // 全部键误摘——与真实 PksDb 重启行为不符；schema 由 open_path 从
        // schemas/*.json 装载，快照期 create_table 已持久化）。
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        let loaded = load_persisted_cache_from(dir_idx, table, 0).expect("快照应通过 seq 门");
        let (corrected, changed) = correct_loaded_cache_from_recovery(loaded, table, &storage, entity)
            .expect("对账应成功");
        assert!(changed, "快照后有写 ⇒ 对账必动键");
        store.caches.insert(table.to_string(), corrected);
        (store, storage)
    }

    #[test]
    fn recovery_correction_finds_post_snapshot_writes() {
        let dir_db = temp_idx_dir();
        let dir_idx = temp_idx_dir();
        let (backend, entity) = persistent_backend(&dir_db, "t1", 1..=10);
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        build_and_persist_snapshot(&dir_db, &dir_idx, "t1", &entity, &storage, &store);

        // 快照后追加写（WAL，bitcask 路由，pax 未 flush ⇒ seq 保持 0）
        for ts in 11..=15 {
            let mut v = HashMap::new();
            v.insert("id".to_string(), json!(ts));
            v.insert("status".to_string(), json!(1));
            v.insert("ts".to_string(), json!(ts));
            storage.insert("t1", ts, v).expect("post-snapshot insert");
        }
        drop(store);
        drop(storage);

        // 重启：同目录重开 backend + 新 store → 加载快照 + 对账
        let (store2, storage2) = reload_with_correction(&dir_db, &dir_idx, "t1", &entity);
        let filters = HashMap::from([("status".to_string(), json!(1))]);
        let rows = store2
            .probe("t1", &filters, &storage2, &entity)
            .expect("probe ok")
            .expect("重启后 status=1 应命中");
        assert_eq!(rows.len(), 15, "重启后须看到快照后追加的 5 行（对账修正）");
        // 幂等性：对账对快照已有的键 remove-then-add，桶内不得重复
        let cache = store2.caches.get("t1").expect("缓存已装机");
        let bucket = cache
            .maps
            .get("i_status")
            .and_then(|m| m.get("1"))
            .expect("status=1 桶应存在");
        assert_eq!(bucket.len(), 15, "桶内行键不得重复（remove-then-add 幂等）");
        assert_eq!(cache.row_count, 15);
        drop(storage2);
        let _ = std::fs::remove_dir_all(&dir_db);
        let _ = std::fs::remove_dir_all(&dir_idx);
    }

    #[test]
    fn recovery_correction_removes_post_snapshot_deletes() {
        let dir_db = temp_idx_dir();
        let dir_idx = temp_idx_dir();
        let (backend, entity) = persistent_backend(&dir_db, "t2", 1..=10);
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        build_and_persist_snapshot(&dir_db, &dir_idx, "t2", &entity, &storage, &store);

        // 快照后删除 ts=5（WAL Delete 条目）
        storage.delete("t2", 5).expect("post-snapshot delete");
        drop(store);
        drop(storage);

        let (store2, storage2) = reload_with_correction(&dir_db, &dir_idx, "t2", &entity);
        let filters = HashMap::from([("status".to_string(), json!(1))]);
        let rows = store2
            .probe("t2", &filters, &storage2, &entity)
            .expect("probe ok")
            .expect("status=1 应命中");
        assert_eq!(rows.len(), 9, "删除须对账摘除（9 行，不含已删 ts=5）");
        assert!(
            rows.iter().all(|r| r.key != 5),
            "已删行不得出现在索引命中中"
        );
        drop(storage2);
        let _ = std::fs::remove_dir_all(&dir_db);
        let _ = std::fs::remove_dir_all(&dir_idx);
    }

    #[test]
    fn recovery_correction_follows_moved_key_on_update() {
        let dir_db = temp_idx_dir();
        let dir_idx = temp_idx_dir();
        let (backend, entity) = persistent_backend(&dir_db, "t3", 1..=10);
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        build_and_persist_snapshot(&dir_db, &dir_idx, "t3", &entity, &storage, &store);

        // 快照后部分列更新：ts=7 的 status 1→3（键搬家：旧桶摘除、新桶加入）
        let upd = HashMap::from([("status".to_string(), json!(3))]);
        storage.update("t3", 7, upd).expect("post-snapshot update");
        drop(store);
        drop(storage);

        let (store2, storage2) = reload_with_correction(&dir_db, &dir_idx, "t3", &entity);
        let old = store2
            .probe("t3", &HashMap::from([("status".to_string(), json!(1))]), &storage2, &entity)
            .expect("probe ok")
            .expect("status=1 应命中");
        assert_eq!(old.len(), 9, "旧键桶须摘除 ts=7");
        assert!(old.iter().all(|r| r.key != 7), "更新行不得留在旧键桶");
        let new = store2
            .probe("t3", &HashMap::from([("status".to_string(), json!(3))]), &storage2, &entity)
            .expect("probe ok")
            .expect("status=3 应命中");
        assert_eq!(new.len(), 1, "新键桶须收入 ts=7");
        assert_eq!(new[0].key, 7);
        drop(storage2);
        let _ = std::fs::remove_dir_all(&dir_db);
        let _ = std::fs::remove_dir_all(&dir_idx);
    }

    #[test]
    fn recovery_correction_idempotent_on_resent_key() {
        let dir_db = temp_idx_dir();
        let dir_idx = temp_idx_dir();
        let (backend, entity) = persistent_backend(&dir_db, "t4", 1..=10);
        let storage: Arc<dyn StorageBackend> = Arc::new(backend);
        let store = SqlIndexStore::new();
        build_and_persist_snapshot(&dir_db, &dir_idx, "t4", &entity, &storage, &store);

        // 快照后重写同键同值（WAL 再来一条 Insert(5)——快照与 WAL 双源同键）
        let mut v = HashMap::new();
        v.insert("id".to_string(), json!(5));
        v.insert("status".to_string(), json!(1));
        v.insert("ts".to_string(), json!(5));
        storage.insert("t4", 5, v).expect("re-insert same key");
        drop(store);
        drop(storage);

        let (store2, storage2) = reload_with_correction(&dir_db, &dir_idx, "t4", &entity);
        let cache = store2.caches.get("t4").expect("缓存已装机");
        let bucket = cache
            .maps
            .get("i_status")
            .and_then(|m| m.get("1"))
            .expect("status=1 桶应存在");
        assert_eq!(bucket.len(), 10, "同键重写不得产生重复条目（10 行原样）");
        assert_eq!(bucket.iter().filter(|k| **k == 5).count(), 1, "行键 5 恰一次");
        assert_eq!(cache.row_count, 10, "row_count 不因重复对账虚增");
        drop(storage2);
        let _ = std::fs::remove_dir_all(&dir_db);
        let _ = std::fs::remove_dir_all(&dir_idx);
    }

}
