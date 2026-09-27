//! 执行入口（自 pax_query.rs 1:1 下沉）：parse_plan + execute_pax_query 主链。

//! DSQP 原生列式查询引擎（BATCH-15 十四期）
//!
//! 设计定位（用户拍板路线）：DSQP 是主打协议，解析/执行/存储两段全自有——
//! 谓词与聚合直接打在 `ColumnarChunk` 的 `ChunkColumn` 原生类型上
//! （FORBP 解码产物 SharedI64/SharedVarStr/…，帧缓存生效），**零 Arrow、
//! 零 DataFusion、零行式回退**。与 SQL 兜底线（pks_provider → DataFusion）
//! 物理隔离：同数据同查询的性能对比即"存储原生执行 vs 引擎+适配层"的直接证据。
//!
//! 能力面（本批）：
//! - 谓词：Mongo 风格 `{col: {"$gte":a,"$lt":b}}`（裸值=Eq，同列多算子 AND）；
//!   数值 I64/U64/F64/Date、VarStr、Decimal128（rescale 对齐）全臂
//! - 聚合：AggregateSpec（count/sum/avg/min/max），多列 GROUP BY hash 聚合
//! - 扫描源：`StorageBackend::scan_columns`（PaxBackend 覆写=真列式 chunk；
//!   bitcask 行存引擎自动回退 `from_rows` 兜底，行为一致）
//!
//! gap 清单（有意不做，逐期补）：多表 join、ORDER BY TOP-K（全量物化后
//! 排序）、子查询/EXISTS。
//!
//! 铁律自检：纯新增模块 + dispatch 单点路由，不写进任何现有执行路径。

use crate::DsqpExecutor;
use crate::error::PksError;
use crate::error::PksResult;
use crate::protocol::{AggregateFunction, AggregateSpec, DsqpRequest, DsqpResponse};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
use pks_common::value::CompactValue;
use serde_json::{json, Value};
use std::collections::HashMap;
use super::aggregate::{acc_fn_name, acc_value, chunk_partial_agg, feed, feed_f64_of, group_key, AccState, PartialAgg};
use super::live_mask::eval_live_mask;
use super::predicates::{compile_predicates, compile_range_hints, ColPredicate};

pub(crate) struct PaxQueryPlan {
    /// scan 投影（用户 fields + 谓词/聚合/分组补列）
    pub(crate) fields: Vec<String>,
    /// 十八期：用户出口投影（原样 fields；None = 用户未指定 = 全列）。
    /// 与 fields 分离——补列只进 scan 不进出口，防谓词列泄漏进结果行。
    pub(crate) user_fields: Option<Vec<String>>,
    pub(crate) predicates: HashMap<String, ColPredicate>,
    pub(crate) agg: Option<AggregateSpec>,
    pub(crate) limit: Option<usize>,
    pub(crate) offset: usize,
}

fn parse_plan(req: &DsqpRequest) -> PaxQueryPlan {
    let mut fields = req.fields.get(&req.table).cloned().unwrap_or_default();
    let predicates = compile_predicates(&req.filters);
    // 十八期修复（点查探针挖出的十四期潜伏 bug）：scan 投影必须并入
    // 谓词列/聚合列/分组列——lazy 流按投影裁列，谓词列被裁掉后
    // eval_live_mask 找不到列会静默放行全表（SF=10 实测：shipdate
    // 窗口谓词 + 仅 l_pk 投影 → count=600 万全表）。eager 路径全列扫描
    // 掩盖了该 bug；补列只影响 scan 范围，出口投影仍按用户 fields。
    for col in predicates.keys() {
        if !fields.iter().any(|f| f == col) {
            fields.push(col.clone());
        }
    }
    if let Some(agg) = &req.aggregate {
        for af in &agg.aggregates {
            if let Some(f) = &af.field
                && !fields.iter().any(|x| x == f)
            {
                fields.push(f.clone());
            }
        }
        for g in &agg.group_by {
            if !fields.iter().any(|x| x == g) {
                fields.push(g.clone());
            }
        }
    }
    let (limit, offset) = req
        .pagination
        .as_ref()
        .map(|p| (Some(p.limit as usize), p.offset as usize))
        .unwrap_or((None, 0));
    PaxQueryPlan {
        user_fields: req.fields.get(&req.table).cloned(),
        fields,
        predicates,
        agg: req.aggregate.clone(),
        limit,
        offset,
    }
}

// ── 主入口 ──────────────────────────────────────────────────────────────

impl DsqpExecutor {
    /// DSQP 原生列式查询（operation = pax_query）
    ///
    /// `aggregate` 有 → GROUP BY 聚合（有 group_by 产出分组行，无则单行）；
    /// 无 → 投影行集（fields 空=全列）。谓词对两形态统一先行过滤。
    #[allow(clippy::too_many_lines)]
    pub fn execute_pax_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let plan = parse_plan(req);

        // scan_columns_iter（流式）而非 scan_columns（Vec 一次性）：lazy 库
        // （open_path_lazy）数据在 lazy_sources mmap 流，Vec 版覆写只读 eager
        // 驻留块——lazy 壳表静默返回空（SF=10 数据集实测踩坑）。iter 版：
        // lazy → 按需解压流（帧缓存路径在此生效）；eager/bitcask → trait
        // 默认实现兜底（scan_columns_pruned / from_rows），三后端语义一致。
        // 十八期 A/B 判定：PKS_PAX_QUERY_NO_HINTS=1 时回退空 hints——
        // 定位 l_pk 窄窗/shipdate 窄窗 0 行回归是否为 hints 下推引入
        let hints = if std::env::var("PKS_PAX_QUERY_NO_HINTS").is_ok() {
            Default::default()
        } else {
            compile_range_hints(&req.filters)
        };
        let (chunk_iter, _partitions) = self
            .storage
            .scan_columns_iter(&req.table, &plan.fields, &hints)
            .map_err(|e| PksError::Internal(format!("pax_query scan failed: {e}")))?;

        // 十六期：免合并流式执行——原路径 merge_chunks 把全部 chunk 物化成
        // 单个 owned 大表（Q6 4 列 × 600 万行全量拷贝），本层逐 chunk 处理
        // 完即释放（内存界 = 单 chunk + 组表/结果集），谓词/聚合/分组语义
        // 与合并路径逐字一致（等价性由 9 存测 + parity 锚 + SF=10 值对拍锁定）。
        // 注意：chunk 间 field_names 顺序可能不同源（不同投影），按名字解析
        // 下标（每 chunk 一次，不在行循环内）。
        let mut data: Vec<HashMap<String, Value>> = Vec::new();
        // 投影分支的 offset/limit 状态跨 chunk 累积
        let mut skipped = 0usize;
        let mut rows_done = 0usize;
        let limit = plan.limit;

        // 聚合分支状态（跨 chunk 共享）
        let mut groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)> = HashMap::new();
        let mut agg_spec_ref: Option<&AggregateSpec> = None;
        // 十七期：全局聚合快路径的本地累加器（无分组列时不进 HashMap）
        let mut global_accs: Option<Vec<AccState>> = None;

        // 十九期：chunk 收集（解块已在流内 rayon 并行——LazyChunkStream
        // PARALLEL_BATCH into_par_iter；collect 的等待恰是并行解码水合）。
        // 聚合分支：chunk 间 rayon 并行谓词+局部聚合，组表按交换律归并
        //（offset/limit 语义是"归并后组表统一 skip/take"，与 chunk 划分
        // 无关，并行安全）。投影分支保持流式（LIMIT 早停依赖 chunk 顺序，
        // 行式化大头由刀② Arrow 直拼解决）。
        let mut data: Vec<HashMap<String, Value>> = Vec::new();
        let mut skipped = 0usize;
        let mut rows_done = 0usize;
        let limit = plan.limit;
        let mut groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)> = HashMap::new();
        let mut agg_spec_ref: Option<&AggregateSpec> = None;
        // 十七期：全局聚合快路径的本地累加器（无分组列时不进 HashMap）
        let mut global_accs: Option<Vec<AccState>> = None;
        // 二十六期：Arrow 直拼出口。response_format="arrow" 时投影分支
        // chunk×活行 → RecordBatch 累积（免逐行 HashMap 装箱），出口统一
        // 进 data_arrow。直拼不可用（Decimal/Compact 列等回退条件）或非
        // arrow 请求 → 完全走原行式路径（双出口互不干扰）。聚合分支
        // 结果量级 = 组数（小），rows→batch 二段转换即可。
        #[cfg(feature = "payload_formats")]
        let want_arrow = req.response_format.as_deref() == Some("arrow");
        #[cfg(not(feature = "payload_formats"))]
        let want_arrow = false;
        #[cfg(feature = "payload_formats")]
        let mut arrow_batches: Vec<arrow_array::RecordBatch> = Vec::new();

        if let Some(spec) = &plan.agg {
            agg_spec_ref = Some(spec);
            let chunks: Vec<_> = chunk_iter
                .collect::<PksResult<Vec<_>>>()
                .map_err(|e| PksError::Internal(format!("pax_query scan chunk failed: {e}")))?;
            use rayon::prelude::*;
            let parts: Vec<PartialAgg> = chunks
                .par_iter()
                .filter_map(|c| chunk_partial_agg(c, &plan))
                .collect();
            // 归并（串行，成本 = 组数 × chunk 数，组数小时可忽略）
            for part in parts {
                match (&mut global_accs, part.global) {
                    (Some(accs), Some(paccs)) => {
                        for (st, pst) in accs.iter_mut().zip(paccs) {
                            st.merge_from(pst);
                        }
                    }
                    (None, Some(paccs)) => global_accs = Some(paccs),
                    _ => {}
                }
                for (key, (display, accs)) in part.groups {
                    match groups.get_mut(&key) {
                        Some(entry) => {
                            for (st, pst) in entry.1.iter_mut().zip(accs) {
                                st.merge_from(pst);
                            }
                        }
                        None => {
                            groups.insert(key, (display, accs));
                        }
                    }
                }
            }
        } else {
            for chunk in chunk_iter {
                let chunk = chunk.map_err(|e| {
                    PksError::Internal(format!("pax_query scan chunk failed: {e}"))
                })?;
                if chunk.num_rows() == 0 {
                    continue;
                }
                let live = eval_live_mask(&chunk, &plan.predicates);
                // 二十六期：Arrow 直拼快路径——arrow 请求时投影分支免行式化。
                // offset/limit 语义与行式路径逐字一致（活行子集上先 skip 后
                // take）；直拼回退 None（Decimal/Compact 列等）时走下方原路径。
                #[cfg(feature = "payload_formats")]
                if want_arrow {
                    let out_fields: Vec<String> = plan
                        .user_fields
                        .clone()
                        .unwrap_or_else(|| chunk.field_names.clone());
                    let mut batch = super::super::pax_query_arrow::chunk_live_to_record_batch(
                        &chunk,
                        &live,
                        &out_fields,
                    );
                    // offset/limit 全局累计（与行式路径跨 chunk 累计一致）：
                    // 本 chunk 贡献区间 [max(0, offset-skipped), min(live, offset+limit-skipped))
                    if let Some(b) = batch.as_mut() {
                        let total_live = b.num_rows();
                        let lo = plan.offset.saturating_sub(skipped);
                        let hi = match limit {
                            Some(l) => (plan.offset + l).saturating_sub(skipped),
                            None => total_live,
                        }
                        .min(total_live);
                        if lo < hi {
                            *b = b.slice(lo, hi - lo);
                            arrow_batches.push(std::mem::take(&mut batch).unwrap());
                        }
                        skipped += total_live;
                        rows_done += hi.saturating_sub(lo);
                    }
                    if !batch.is_none() {
                        // 本 chunk 无贡献（空活行）但 LIMIT 未到——继续下一 chunk
                    }
                    if let Some(l) = limit {
                        if rows_done >= l {
                            break; // LIMIT 早停（与行式路径同）
                        }
                    }
                    if batch.is_none() {
                        // 直拼回退（None：Decimal/Compact 列等）——落穿到
                        // 行式路径补票（语义兜底；arrow_batches 已推的批与
                        // 行式 data 并存 = 出口降级 JSON 由调用方裁决）
                        let _ = &mut arrow_batches;
                    } else {
                        continue;
                    }
                }
                // 投影分支流式化：offset 跨 chunk 累积；LIMIT 命中即早停
                //（下游 scan_columns_iter 的迭代器惰性，早停 = 不再解压
                // 后续 chunk——点查场景大收益）
                // 十八期：出口投影用 user_fields（原样用户 fields），
                // 不含 parse_plan 补进的谓词/聚合列
                let out_fields: &[String] = plan.user_fields.as_deref().unwrap_or(&[]);
                let proj: Vec<(usize, &String)> = if out_fields.is_empty() {
                    chunk
                        .field_names
                        .iter()
                        .enumerate()
                        .map(|(i, n)| (i, n))
                        .collect()
                } else {
                    out_fields
                        .iter()
                        .filter_map(|f| {
                            chunk
                                .field_names
                                .iter()
                                .position(|n| n == f)
                                .map(|i| (i, &chunk.field_names[i]))
                        })
                        .collect()
                };
                for i in 0..chunk.num_rows() {
                    if !live.get(i) {
                        continue;
                    }
                    if skipped < plan.offset {
                        skipped += 1;
                        continue;
                    }
                    if let Some(lim) = limit
                        && rows_done >= lim
                    {
                        break;
                    }
                    let mut row = serde_json::Map::with_capacity(proj.len());
                    for &(ci, name) in &proj {
                        row.insert(name.clone(), chunk.columns[ci].get_compact(i).to_json_value());
                    }
                    data.push(HashMap::from_iter(row));
                    rows_done += 1;
                }
                if let Some(lim) = limit
                    && rows_done >= lim
                {
                    break; // 早停：后续 chunk 不再解压
                }
            }
        }

        // 聚合分支收尾：组表 → 行（SQL 语义：无 GROUP BY 空集全局聚合返回一行）
        // 十七期：全局聚合走 global_accs（不再过空键 HashMap 兜底）
        if let Some(spec) = agg_spec_ref {
            let rows: Vec<HashMap<String, Value>> = if spec.group_by.is_empty() {
                let accs = global_accs
                    .get_or_insert_with(|| vec![AccState::default(); spec.aggregates.len()]);
                let mut row = serde_json::Map::new();
                for (ai, af) in spec.aggregates.iter().enumerate() {
                    let name = af.alias.clone().unwrap_or_else(|| {
                        format!(
                            "{}_{}",
                            acc_fn_name(&af.function),
                            af.field.clone().unwrap_or_else(|| "*".into())
                        )
                    });
                    row.insert(name, acc_value(&accs[ai], &af.function));
                }
                vec![HashMap::from_iter(row)]
            } else {
                groups
                    .into_values()
                    .skip(plan.offset)
                    .take(plan.limit.unwrap_or(usize::MAX))
                    .map(|(group_vals, accs)| -> HashMap<String, Value> {
                        let mut row = serde_json::Map::new();
                        for (gi, g) in spec.group_by.iter().enumerate() {
                            row.insert(
                                g.clone(),
                                group_vals.get(gi).cloned().unwrap_or(Value::Null),
                            );
                        }
                        for (ai, af) in spec.aggregates.iter().enumerate() {
                            let name = af.alias.clone().unwrap_or_else(|| {
                                format!(
                                    "{}_{}",
                                    acc_fn_name(&af.function),
                                    af.field.clone().unwrap_or_else(|| "*".into())
                                )
                            });
                            row.insert(name, acc_value(&accs[ai], &af.function));
                        }
                        HashMap::from_iter(row)
                    })
                    .collect()
            };
            data = rows;
            // 二十六期：聚合分支 arrow 模式——组表行 → RecordBatch 进
            // data_arrow（组数小，二段转换无税感）；直拼回退（类型混合
            // 等）保 JSON 出口
            #[cfg(feature = "payload_formats")]
            if want_arrow {
                if let Some(b) = super::super::pax_query_arrow::rows_to_record_batch(&data) {
                    arrow_batches = vec![b];
                    data = Vec::new(); // data 让位（出口 data_arrow 携带）
                }
            }
        }

        // 二十六期出口：arrow 模式——批序列化进 data_arrow，data 留空
        //（老客户端读 data=[] + total 判空；协议 v1.6 S4 协商字段已建）。
        // 聚合分支：rows_to_record_batch 二段转换（组数小）；投影分支
        // 批已在循环内累积。arrow 模式但直拼全程回退（批空 + data 非空）
        // = 混合形态：保 JSON 出口（一致性优先，不双轨混出）。
        // BATCH-43 附修：arrow_batches 声明在 #[cfg(payload_formats)] 门内
        // （上方 want_arrow 处），total 的引用必须同门对齐——否则默认
        // feature 集编译断裂（E0425，f9fcfa0d 只在 payload_formats 下验证过）。
        #[cfg(feature = "payload_formats")]
        let total =
            data.len() as u64 + arrow_batches_len(&arrow_batches) as u64;
        #[cfg(not(feature = "payload_formats"))]
        let total = data.len() as u64;
        #[cfg(feature = "payload_formats")]
        let data_arrow = if want_arrow && !arrow_batches.is_empty() {
            encode_arrow_batches(&arrow_batches)
        } else {
            None
        };
        #[cfg(not(feature = "payload_formats"))]
        let data_arrow: Option<String> = None;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            data_arrow,
            operation: "pax_query".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

/// arrow 模式下 total 口径：行数合计（批行数；聚合回退走 data.len()）
#[cfg(feature = "payload_formats")]
fn arrow_batches_len(batches: &[arrow_array::RecordBatch]) -> usize {
    batches.iter().map(|b| b.num_rows()).sum()
}

/// 批组 → Arrow IPC stream → base64（与 arrow_util::encode_data_arrow 同
/// 编码链；输入从行式换成批组——免逐行装箱）
#[cfg(feature = "payload_formats")]
fn encode_arrow_batches(batches: &[arrow_array::RecordBatch]) -> Option<String> {
    use base64::Engine;
    let first = batches.first()?;
    let mut buf = Vec::new();
    {
        let mut w = arrow_ipc::writer::StreamWriter::try_new(&mut buf, first.schema().as_ref())
            .ok()?;
        for b in batches {
            w.write(b).ok()?;
        }
        w.finish().ok()?;
    }
    use base64::engine::general_purpose::STANDARD;
    Some(STANDARD.encode(buf))
}
