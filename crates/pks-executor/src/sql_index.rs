//! SQL 二级索引的惰性内存哈希索引（#3 索引增强版）。
//!
//! 设计要点：
//! - 索引**元数据**权威存储于 `EntityDef.indexes`（`IndexMeta`），随 `schema.json` 持久化。
//! - 本结构仅持有**构建后的内存倒排表**：`index_name -> (composite_key -> Vec<row_key>)`。
//!   composite_key 为各键列（或表达式求值结果）的规范化拼接，支持单列 / 多列 / 表达式键。
//! - **惰性构建**：首次命中某索引查询时，从 `storage.scan` 全表构建，之后复用。
//! - **写即失效**：任意写调用 [`SqlIndexStore::mark_dirty`]，下次查询重新惰性构建（回退全扫语义）。
//! - **部分索引**：`predicate` 不满足的行不入索引（构建 / 写路径均校验）。
//! - **INCLUDE**：元数据持久化并随索引维护；索引覆盖扫描（index-only）优化待请求投影打通后启用。
//! - **UNIQUE**：[`SqlIndexStore::unique_violation_existing`]（建索引预检）与
//!   [`SqlIndexStore::enforce_unique`]（写路径强制）保证唯一约束。
//! - **安全回退**：任何无法可靠命中的情况一律返回 `None`，调用方回退到全表扫描，保证正确性。

use crate::entity::{IndexKeyPart, IndexMeta};
use crate::error::PksResult;
use crate::sql_index_expr::{eval_key, eval_predicate, ColumnResolver};
use crate::storage::pks_backend::utils::filter::filter_rows;
use crate::storage::pks_backend::{Row, StorageBackend};
use dashmap::DashMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 复合键各部分的拼接分隔符（U+001F UNIT SEPARATOR，不会出现在合法列值文本中）。
const KEY_SEP: char = '\u{1f}';

/// SQL 二级索引的内存倒排表存储（实例级隔离：每个 PksDb 各自的执行器持有一份）。
#[derive(Default)]
pub struct SqlIndexStore {
    /// table -> 内存倒排表（含脏标记）。
    caches: DashMap<String, TableIndexCache>,
}

/// 单表的内存倒排表。
#[derive(Default)]
struct TableIndexCache {
    /// 是否已从 storage 构建（false = 脏，下次查询重建）。
    valid: bool,
    /// index_name -> (composite_key_string -> row keys)
    maps: HashMap<String, HashMap<String, Vec<i64>>>,
}

impl SqlIndexStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 标记某表索引缓存失效（任意写后调用）。下次查询重新惰性构建。
    pub fn mark_dirty(&self, table: &str) {
        self.caches.remove(table);
    }

    /// 移除某表的索引缓存（DROP INDEX 后调用）。
    pub fn drop_table(&self, table: &str) {
        self.caches.remove(table);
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
        let rows: Vec<Row> = storage.scan(table)?;
        let mut cache = TableIndexCache::default();
        for idx in entity.indexes.values() {
            let mut map: HashMap<String, Vec<i64>> = HashMap::new();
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
            }
            cache.maps.insert(idx.name.clone(), map);
        }
        cache.valid = true;
        self.caches.insert(table.to_string(), cache);
        Ok(())
    }

    /// 在 SELECT 路径中探测 SQL 索引命中。
    ///
    /// 仅当存在「全部键列为普通列、且均出现在等值 filters 中」的索引时才尝试点查；
    /// 表达式键索引需查询侧显式出现同表达式（planner 职责，见 pushdown 任务），此处不强行命中。
    /// 返回命中的行（经 `filter_rows` 二次过滤）；无命中 / 无索引 / 不可靠时返回 `None` 回退全扫。
    pub fn probe(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        storage: &Arc<dyn StorageBackend>,
        entity: &crate::entity::EntityDef,
    ) -> PksResult<Option<Vec<Row>>> {
        if filters.is_empty() || entity.indexes.is_empty() {
            return Ok(None);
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

        let need_build = self
            .caches
            .get(table)
            .map(|c| !c.valid)
            .unwrap_or(true);
        if need_build {
            self.build(table, storage, entity)?;
        }
        let cache = match self.caches.get(table) {
            Some(c) => c,
            None => return Ok(None),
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

        // 收集命中行（按存储行 key 去重，避免 $in 多值命中同一行重复）。
        let mut seen: HashSet<i64> = HashSet::new();
        let mut hit_rows: Vec<Row> = Vec::new();
        for cand in &candidates {
            if let Some(keys) = cache.maps.get(&idx.name).and_then(|m| m.get(cand)) {
                for k in keys {
                    if seen.insert(*k) {
                        if let Ok(Some(arc_row)) = storage.get(table, *k) {
                            hit_rows.push((*arc_row).clone());
                        }
                    }
                }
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
        new_values: &HashMap<String, Value>,
        exclude_row_key: Option<i64>,
    ) -> PksResult<bool> {
        if !meta.unique {
            return Ok(false);
        }
        let Some(new_key) = self.compute_index_key_string(meta, new_values) else {
            return Ok(false); // 新行键为 NULL / 不可求值，UNIQUE 不计重复
        };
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
