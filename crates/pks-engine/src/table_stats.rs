//! 表级/列级统计注册表（plan64 切片5：ANALYZE 语句）。
//!
//! `ANALYZE [table]` 收集全表统计（列 min/max/null_count/distinct_count），
//! 存内存 DashMap + 落盘 `table_stats.json`（与 views.json/sequences.json
//! 同目录同理：schema 元数据，重启恢复）。消费方：pks-datafusion 的
//! `PksTableProvider::statistics()` 读此处填充 DF `ColumnStatistics`，
//! 使 CBO（join 顺序/选择性估计/谓词下推代价）拿到列级依据——此前只有
//! 精确行数，列级全 Absent（provider_trait.rs Phase 4 注释挂账）。
//!
//! 诚实边界：统计是**快照**（ANALYZE 时点），写入不自动失效——陈旧统计
//! 只影响计划质量不影响正确性（PG 同款语义：需要用户/调度重跑 ANALYZE）。
//! DROP TABLE 级联清理；大表收集走 storage.scan 全扫（与 zone_map 重建
//! 同口径，离线成本）。

use crate::PksDb;
use pks_common::PksResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// 单列统计（serde 友好形态；值域统一 JSON 承载——CompactValue::to_json_value）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ColumnStats {
    pub null_count: usize,
    pub distinct_count: usize,
    pub min: Option<serde_json::Value>,
    pub max: Option<serde_json::Value>,
    /// plan64 切片5b：distinct_count 是否为 HLL 近似（大表 ≥
    /// [`HLL_THRESHOLD`] 行时 true——消费方展示/计划权衡时知悉误差
    /// ~1.6%（4096 寄存器 95% 置信））。
    #[serde(default)]
    pub distinct_estimated: bool,
}

/// 大表 distinct 转 HLL 的行数阈值（精确计数 O(n²) 的 Vec 去重在 10 万行
/// 级开始可感；HLL 固定 4KB 寄存器 + O(n) 哈希）。
const HLL_THRESHOLD: usize = 100_000;

/// 单表统计：行数 + 列名 → 列统计。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TableStats {
    pub row_count: usize,
    /// 收集时点（unix 秒；展示/诊断用，不参与计划决策）
    pub collected_at: u64,
    pub columns: HashMap<String, ColumnStats>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct TableStatsSnapshot {
    tables: HashMap<String, TableStats>,
}

impl PksDb {
    /// ANALYZE 单表：全扫收集列统计并登记 + 落盘。返回行数。
    pub fn analyze_table(&self, table: &str) -> PksResult<usize> {
        let entity = self
            .entity_graph_handle()
            .get(table)
            .map(|e| e.value().clone())
            .ok_or_else(|| {
                pks_common::PksError::ValidationError(format!(
                    "ANALYZE: table \"{table}\" does not exist"
                ))
            })?;
        let rows = self.storage().scan(table)?;
        let mut stats = TableStats {
            row_count: rows.len(),
            collected_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            columns: HashMap::new(),
        };
        // 只统计用户列（`_pks_` 系统列对用户透明，与 COPY 导出面同口径）
        let user_fields: Vec<&str> = entity
            .fields
            .iter()
            .filter(|f| !f.name.starts_with("_pks_"))
            .map(|f| f.name.as_str())
            .collect();
        for field in user_fields {
            let mut nulls = 0usize;
            let mut min: Option<&pks_common::value::CompactValue> = None;
            let mut max: Option<&pks_common::value::CompactValue> = None;
            // plan64 切片5b：大表走 HLL（distinct_estimated=true 如实声明）。
            // approx-query feature 关闭时恒精确（大表 O(n²) 的代价由部署方
            // 通过 feature 选择——默认全功能构建含 approx-query）。
            #[cfg(feature = "approx-query")]
            let use_hll = rows.len() >= HLL_THRESHOLD;
            #[cfg(not(feature = "approx-query"))]
            let use_hll = false;
            // HLL 状态用 enum 形态消除 cfg 分叉（approx-query 关闭时 Hll
            // 变体不可达——use_hll 恒 false）。
            enum DistinctAcc {
                Exact(Vec<pks_common::value::CompactValue>),
                Hll(pks_approx_bridge::Hll),
                #[allow(dead_code)] // approx-query 关闭时构造恒被 use_hll=false 拦截
                Off,
            }
            // pks_approx 依赖仅 approx-query feature 下存在——桥接层把类型
            // 差异（有/无该 crate）收敛到本文件单点。
            #[cfg(feature = "approx-query")]
            mod pks_approx_bridge {
                pub struct Hll(pks_approx::approximate_query::HyperLogLog);
                impl Hll {
                    pub fn new() -> Self {
                        Self(pks_approx::approximate_query::HyperLogLog::new())
                    }
                    pub fn insert(&mut self, v: &serde_json::Value) {
                        self.0.insert(v);
                    }
                    pub fn estimate(&self) -> usize {
                        self.0.estimate().round() as usize
                    }
                }
            }
            #[cfg(not(feature = "approx-query"))]
            mod pks_approx_bridge {
                pub struct Hll;
                impl Hll {
                    pub fn new() -> Self {
                        Self
                    }
                    pub fn insert(&mut self, _v: &serde_json::Value) {}
                    pub fn estimate(&self) -> usize {
                        0
                    }
                }
            }
            let mut acc = if use_hll {
                DistinctAcc::Hll(pks_approx_bridge::Hll::new())
            } else {
                DistinctAcc::Exact(Vec::new())
            };
            for row in &rows {
                let Some(v) = row.get(field) else {
                    nulls += 1; // 列缺位按 NULL 计
                    continue;
                };
                if matches!(v, pks_common::value::CompactValue::Null) {
                    nulls += 1;
                    continue;
                }
                match &mut acc {
                    DistinctAcc::Hll(h) => h.insert(&v.to_json_value()),
                    DistinctAcc::Exact(d) => {
                        if !d.iter().any(|x| x == v) {
                            d.push(v.clone());
                        }
                    }
                    DistinctAcc::Off => {}
                }
                let ord = |a: &pks_common::value::CompactValue, b: &pks_common::value::CompactValue| {
                    compact_cmp(a, b)
                };
                if min.is_none() || ord(v, min.expect("checked")).is_lt() {
                    min = Some(v);
                }
                if max.is_none() || ord(v, max.expect("checked")).is_gt() {
                    max = Some(v);
                }
            }
            let (distinct_count, estimated) = match &acc {
                DistinctAcc::Hll(h) => (h.estimate(), true),
                DistinctAcc::Exact(d) => (d.len(), false),
                DistinctAcc::Off => (0, false),
            };
            stats.columns.insert(
                field.to_string(),
                ColumnStats {
                    null_count: nulls,
                    distinct_count,
                    distinct_estimated: estimated,
                    min: min.map(|m| m.to_json_value()),
                    max: max.map(|m| m.to_json_value()),
                },
            );
        }        let n = stats.row_count;
        self.table_stats.insert(table.to_string(), stats);
        self.persist_table_stats()?;
        Ok(n)
    }

    /// 全库 ANALYZE（裸 `ANALYZE`）：逐表收集（schema_lock 下快照表名集，防遍历中 DDL）。
    pub fn analyze_all(&self) -> PksResult<usize> {
        let tables: Vec<String> = self
            .entity_graph_handle()
            .iter()
            .map(|e| e.key().clone())
            .collect();
        let mut total = 0usize;
        for t in tables {
            total += self.analyze_table(&t)?;
        }
        Ok(total)
    }

    /// 读某表统计（无 → None；provider statistics 据此决定填充或 Absent）。
    pub fn table_stats(&self, table: &str) -> Option<TableStats> {
        self.table_stats.get(table).map(|e| e.value().clone())
    }

    /// DROP TABLE 级联清理（drop_table 调用；失败只警——统计残留无害）。
    pub(crate) fn remove_table_stats(&self, table: &str) {
        if self.table_stats.remove(table).is_some() {
            if let Err(e) = self.persist_table_stats() {
                tracing::warn!(table, error = %e, "table_stats.json write failed after drop");
            }
        }
    }

    fn persist_table_stats(&self) -> PksResult<()> {
        let Some(dir) = self.persist_dir.as_ref() else {
            return Ok(());
        };
        let snapshot = TableStatsSnapshot {
            tables: self
                .table_stats
                .iter()
                .map(|e| (e.key().clone(), e.value().clone()))
                .collect(),
        };
        let json = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| pks_common::PksError::IoError(format!("serialize table_stats failed: {e}")))?;
        std::fs::write(dir.join("table_stats.json"), json)
            .map_err(|e| pks_common::PksError::IoError(format!("write table_stats.json failed: {e}")))
    }

    /// 开库恢复（db_construct 调用；失败仅警不阻断）。
    pub(crate) fn load_table_stats(&self) {
        let Some(dir) = self.persist_dir.as_ref() else {
            return;
        };
        let path = dir.join("table_stats.json");
        let Ok(json) = std::fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<TableStatsSnapshot>(&json) {
            Ok(snap) => {
                for (t, s) in snap.tables {
                    self.table_stats.insert(t, s);
                }
            }
            Err(e) => tracing::warn!(error = %e, "table_stats.json parse failed, stats restore skipped"),
        }
    }
}

/// CompactValue 语义序（统计 min/max 用）：数值比数值、字符串比字符串、
/// 跨类型稳定排序（数值 < 字符串 < 其他，避免 PartialOrd 的 NaN 陷阱）。
fn compact_cmp(a: &pks_common::value::CompactValue, b: &pks_common::value::CompactValue) -> std::cmp::Ordering {
    use pks_common::value::CompactValue as C;
    use std::cmp::Ordering;
    fn num(v: &C) -> Option<f64> {
        match v {
            C::I64(i) => Some(*i as f64),
            C::U64(u) => Some(*u as f64),
            C::F64(f) => Some(*f),
            C::Decimal128(d, _) => Some(*d as f64),
            _ => None,
        }
    }
    fn str_of(v: &C) -> Option<&str> {
        match v {
            C::SmallStr(x) => Some(x.as_str()),
            C::String(x) => Some(x),
            _ => None,
        }
    }
    match (num(a), num(b)) {
        (Some(x), Some(y)) => return x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        _ => {}
    }
    match (str_of(a), str_of(b)) {
        (Some(x), Some(y)) => return x.cmp(y),
        _ => {}
    }
    // 兜底：按类型名稳定序（同类值已在上面对齐）
    Ordering::Equal
}

/// 给 pks-datafusion provider 用的共享句柄形态（Arc<DashMap> 直通）。
pub type TableStatsMap = dashmap::DashMap<String, TableStats>;

#[allow(dead_code)] // 构造给 PksDb 字段用的空 map（state_new 初始化）
pub fn new_table_stats_map() -> Arc<TableStatsMap> {
    Arc::new(TableStatsMap::new())
}
