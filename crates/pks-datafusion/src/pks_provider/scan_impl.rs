use super::*;
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, Result};
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::Expr;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;
pub(crate) async fn scan_impl(
    provider: &PksTableProvider,
    state: &dyn datafusion::catalog::Session,
    projection: Option<&Vec<usize>>,
    filters: &[Expr],
    limit: Option<usize>,
) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
    // plan64 切片3b（JOIN 读己写）：会话活跃事务 + 本表有 pending 写 →
    // 走 overlay 路径：storage 全行 → 内存应用 pending（Delete 剔/Update
    // PATCH 替换/Insert 补入）→ 单 MemTable。绕开点查/过滤下推/流式快
    // 路径（谓词由 DataFusion FilterExec 兜底——filters 下声明见返回处）。
    // 事务内 JOIN 是低频路径，正确性优先于性能。无 pending → None 原路。
    if let (Some(overlay), Some(exec)) = (&provider.txn_overlay, &provider.overlay_executor)
        && let Some(txn_id) = overlay()
    {
        if let Some(pending_rows) = exec.txn_pending_rows(&txn_id, &provider.table) {
            let deleted: std::collections::HashSet<i64> =
                exec.txn_deleted_keys(&txn_id, &provider.table).into_iter().collect();
            // 存储现行（剔除被删行）+ pending 行（Insert 新行 / Update 已合并旧行）
            let mut rows: Vec<Row> = provider
                .storage
                .scan(&provider.table)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan failed: {e}").into())
                })?
                .into_iter()
                .filter(|r| !deleted.contains(&r.key))
                // pending 覆盖的行由 overlay 版本顶替（Update/Insert 都已
                // 含全字段；旧存储版本不能同时出现——key 冲突双行）
                .filter(|r| {
                    !pending_rows
                        .iter()
                        .any(|p| p.key == r.key)
                })
                .collect();
            rows.extend(pending_rows);
            // schema 面与下方 target_fields 逻辑一致（投影子集或全字段）。
            // overlay 行是"进行中"数据：pending Insert 缺列 = NULL（V3 短行
            // 语义），schema 侧必须全列 nullable——PK 列声明 non-nullable 会
            // 在 rows_to_record_batch 的 Arrow 校验上炸（"declared as
            // non-nullable but contains null values"，s3b 测试实锚）。
            let projected: Option<Vec<FieldDef>> = projection.and_then(|idx| {
                if idx.is_empty() {
                    return None;
                }
                let f: Vec<FieldDef> = idx
                    .iter()
                    .filter_map(|&i| provider.visible_fields.get(i).cloned())
                    .collect();
                if f.len() == idx.len() { Some(f) } else { None }
            });
            let (target_fields, schema, mem_projection): (
                &[FieldDef],
                SchemaRef,
                Option<&Vec<usize>>,
            ) = match &projected {
                Some(fields) => (fields.as_slice(), nullable_schema(fields), None),
                None => (
                    provider.visible_fields.as_slice(),
                    nullable_schema(provider.visible_fields.as_slice()),
                    projection,
                ),
            };
            let _ = target_fields;
            let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
                DataFusionError::External(format!("Arrow conversion failed: {e}").into())
            })?;
            let mem_table = MemTable::try_new(schema, vec![vec![batch]])?;
            // 谓词不声明精确（DF 保留 FilterExec 过滤 pending 行——未下推）
            return mem_table.scan(state, mem_projection, &[], limit).await;
        }
    }
    // 投影子集（仅 Some 非空才下推；None/Some([]) 交 MemTable）。
    // 索引针对 schema()（= visible_fields），映射必须用 visible_fields。
    let projected: Option<Vec<FieldDef>> = projection.and_then(|idx| {
        if idx.is_empty() {
            return None;
        }
        let f: Vec<FieldDef> = idx
            .iter()
            .filter_map(|&i| provider.visible_fields.get(i).cloned())
            .collect();
        // 所有索引必须命中，否则放弃下推、回退保安全
        if f.len() == idx.len() { Some(f) } else { None }
    });

    // filter 下推（#1）：仅 $eq 点查下推存储层（命中行少，行路径开销小）。
    // 范围谓词不再下推：低选择性范围（如 l_quantity < 24 命中 90%+）会把
    // 全表行化后再转 Arrow——改为列直出 + DataFusion FilterExec 向量化过滤。
    let mut eq_filters = build_eq_filters(filters);
    // P3（RLS lazy 通道）：lazy 流式扫描的归属白名单（Inject 决策时填充，
    // 流式构造处经 PksScanExec::with_owner_allowed 接入 chunk 层裁剪）
    let mut lazy_owner_allowed: Option<Vec<String>> = None;

    // 行级归属过滤（读侧自动注入）：在存储层 filter 里追加
    // `_pks_owner ∈ 当前身份组`（$in 形态，parse_filter 消费；单元素组 =
    // 等值语义。hidden 列不在 Arrow schema，用户无法用 Expr 表达——内部
    // 注入是唯一通道，也是安全通道）。strict 档无归属列表 / 受保护表无
    // principal → fail-closed 拒绝。超管/内部表/off 档跳过。
    match crate::auth::owner_read_decision(
        &provider.table,
        crate::auth::has_owner_field(&provider.entity.fields),
        crate::auth::current_principal().as_ref(),
    ) {
        crate::auth::OwnerReadDecision::Inject(group) => {
            // P2x→P3 演进（RLS lazy 通道）：P2x 期此处对 lazy 表 fail-closed
            // 拒绝（流式路径不消费 eq_filters，归属过滤被静默旁路）。P3 落地
            // chunk 层 owner 白名单裁剪（PksScanExec::with_owner_allowed，
            // owner 列是 hidden 列不在 Arrow schema——chunk 裁剪是唯一权威
            // 过滤点），lazy 表不再拒绝。白名单同时仍注入 eq_filters（eager
            // 点查路径与下方 scan_columns eager 兜底路径继续生效）。
            // 值形态是 {"$in": [...]} 对象而非纯等值字面量——不走
            // build_eq_filters 的值槽，直接组键值对（scan_filtered →
            // parse_filter 按对象操作符解析 $in）。
            lazy_owner_allowed = Some(group.clone());
            eq_filters.insert(
                crate::auth::OWNER_FIELD.into(),
                serde_json::json!({ "$in": group }),
            );
        }
        crate::auth::OwnerReadDecision::DenyAll => {
            return Err(DataFusionError::Execution(format!(
                "table '{}': {}",
                provider.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        crate::auth::OwnerReadDecision::Skip => {}
    }

    // 目标列 FieldDef：投影子集或全字段（决定输出 schema 与列直出的投影）。
    let (target_fields, schema, mem_projection): (
        &[FieldDef],
        SchemaRef,
        Option<&Vec<usize>>,
    ) = match &projected {
        Some(fields) => (fields.as_slice(), fields_to_schema(fields), None),
        None => (provider.visible_fields.as_slice(), provider.schema(), projection),
    };

    if !eq_filters.is_empty() {
        // plan36 S2 守卫：lazy 表键索引在磁盘 idx 里，scan_filtered 点查路径
        // 只查内存表会静默漏数据——回退全表流式扫描 + FilterExec 兜底
        // （正确性优先；点查快路径等 idx 点查索引再接）。
        if !provider.storage.has_lazy_scan(&provider.table) {
            // ── 主键等值快路径（plan47 W1）：O(1) key_index 直查 ──
            // 背景：scan_filtered 是 Aeris 候选块 + 逐块 SIMD 的"伪点查"，
            // 耗时随表规模线性增长（实测 1M 行 20.6ms，比同表全列扫慢 6x+
            // ——duckdb_micro_bench 点查根因，见 external_comparison.md §2.3.2）。
            // DSQP 按 key 的 get 本来就走 PaxTable.key_index（16 分片 O(1)），
            // SQL 等值主键谓词与它完全同语义，只是此前没接线。
            //
            // 安全边界（全部不满足即落回 scan_filtered，行为零变化）：
            // - 谓词恰好只有主键一个 eq（复合过滤如 id=1 AND cat=2 不走——
            //   get 只按 key 定位，其余谓词会被静默丢弃）；
            // - 主键是整型（key_index 域是 i64）；
            // - 无 RLS owner 注入（eq_filters 里有 _pks_owner 时它就是第二个
            //   谓词，已被上一条排除，此处防御性再查一次）；
            // - lazy 表（上方守卫已挡）。
            if eq_filters.len() == 1 && lazy_owner_allowed.is_none() {
                if let Some(pk) = provider.entity.primary_key() {
                    if let Some(v) = eq_filters.get(pk.name.as_str())
                        && PksTableProvider::is_integer_type(&pk.field_type)
                        && let Some(key) = v.as_i64()
                    {
                        return provider
                            .point_lookup_by_pk(
                                state,
                                &target_fields,
                                &schema,
                                mem_projection,
                                limit,
                                key,
                            )
                            .await;
                    }
                }
            }

            // 等值点查路径：行语义接口（scan_filtered），Aeris+SIMD 剪枝、命中行少。
            // 下推的谓词已声明 Exact，DataFusion 不再重复过滤 → MemTable 不传 filter。
            let rows = provider
                .storage
                .scan_filtered(&provider.table, &eq_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
                })?;
            let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
                DataFusionError::External(format!("Arrow conversion failed: {e}").into())
            })?;
            let mem_table = MemTable::try_new(schema, vec![vec![batch]])?;
            return mem_table.scan(state, mem_projection, &[], limit).await;
        }
    }

    // P0 列直出路径（无谓词下推的投影/全表扫描）：scan_columns 直接产出列块
    // （pax 列存零行组装），每 chunk 一个 RecordBatch 分区——大表不再单 batch
    // 全量物化（OOM 上限解除 + DataFusion 分区并行解锁）。
    // plan29：eager MemTable 包装替换为 PksScanExec 流式 plan——chunk→batch
    // 转换在流被 poll 时才做（惰性），消灭"全表 chunks + 全部 batches 双份驻留"。
    //
    // 空投影（count(*) 等无列聚合，优化器传 Some(&[])）：上方 projected 把它
    // 降级为全字段——旧路径靠 MemTable 应用空投影出 0 列 batch；PksScanExec
    // 无投影层可套，须显式走 0 列分支，否则物理 schema 列数与逻辑投影不符，
    // DataFusion 物理计划校验直接报错。行数由 chunk.keys 携带，列数据被
    // 0 列分支忽略。
    //
    // plan32 W2.5：空投影改走 scan_keys_pruned——列零接触（旧路径按 trait
    // 契约"空字段=全列"拉全列只为拿行数），且与 plan30 剪枝叠加时只数
    // 未剪块。DSQP count(*) 不走本链路（executor O(1) 快路径），不受影响。
    //
    // plan30：范围谓词提取为 RangeHint 传入——块级 zone map 与区间交空 →
    // 整块跳过。过滤权威仍在 FilterExec（范围算子声明 Inexact：谓词进 scan
    // 但 DF 保留过滤兜底），hints 纯减少数据搬运。
    let mut hints = build_range_hints(filters, &provider.visible_fields);
    if std::env::var("PKS_HINT_TRACE").ok().as_deref() == Some("1") && !hints.is_empty() {
        eprintln!("[hint_trace] table={} hints={:?}", provider.table, hints);
    }
    // C-2（2026-10-21）：JSONB/数组 包含谓词的倒排/ZoneMap 索引选择识别。
    // 与 ZoneMap hints 同源管线：识别后携带进 PksScanExec（EXPLAIN 可见），
    // 完成审计 §七 C-2 "索引选择"接线。纯识别 + 携带，不改既有扫描语义
    // （谓词权威仍由 DataFusion FilterExec 兜底）。
    let inv_selections = build_inverted_index_selections(filters, &provider.visible_fields);
    // C-2 深化：GIN 候选率基线（扫描前的存储层剪枝计数）。仅在识别出
    // 包含谓词时取——无探测则不挂指标（EXPLAIN 不出无意义的 0 行）。
    let gin_baseline = if inv_selections.is_empty() {
        None
    } else {
        Some(crate::datafusion::pks_scan_exec::current_gin_prune_snapshot())
    };
    if std::env::var("PKS_INVINDEX_TRACE").ok().as_deref() == Some("1")
        && !inv_selections.is_empty()
    {
        eprintln!(
            "[invindex_trace] table={} selections={:?}",
            provider.table, inv_selections
        );
    }
    // BATCH-15 九期后续：剪枝开关（值对拍用）。off = 产空 hint 表——
    // 链路照常走（zero-hint 快路径），行为等价于剪枝不存在。
    // 用途：tpch_bench 双跑值 diff（on/off 各跑一遍比对结果）——Q6 误剪
    // SUM 值静默错误能潜伏正是缺这道门；常开无额外成本（HashMap 已空即跳）。
    // 进程内原子开关而非 env（新版 rustc set_var/remove_var 是 unsafe，
    // 且静态保证无并发翻转窗口）。
    if crate::storage::zone_prune_disabled() {
        hints.clear();
    }
    // plan36 S2：lazy 表走流式扫描——chunk 按需解压（iter），分区数 =
    // 块数（并行度上限）。eager 表维持 plan29 Vec 语义（行为零变化）。
    // plan37：无锁并行流（LazyChunkStream 直取，解码不串行化）。
    if provider.storage.has_lazy_scan(&provider.table) {
        let empty_proj = projection.is_some_and(|idx| idx.is_empty());
        let names: Vec<String> = if empty_proj {
            // 空投影（count(*) 等）：出 0 列 chunk 靠 keys 钉行数
            Vec::new()
        } else {
            target_fields.iter().map(|f| f.name.clone()).collect()
        };
        let out_fields = if empty_proj {
            Vec::new()
        } else {
            target_fields.to_vec()
        };
        let schema = fields_to_schema(&out_fields);
        let stream = provider
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
            .map(|pax| {
                // 空投影走 keys-only 流：全列跳帧不解压（COUNT(*) 只付
                // 块头+keys 的钱，不再为拿行数解压整表）
                // C-2：包含谓词 → GinProbe 探测列表（存储层 stable 块
                // 解出后按需建 posting 做候选集行剪枝；空投影无列数据不传）。
                let gin_probes = gin_probes_from_selections(&inv_selections);
                let res = if empty_proj {
                    pax.lazy_chunk_stream_keys_only(&provider.table, &hints)
                } else {
                    pax.lazy_chunk_stream(&provider.table, &names, &hints, &gin_probes)
                };
                res.map_err(|e| {
                    DataFusionError::External(format!(
                        "PKS lazy_chunk_stream failed: {e}"
                    ).into())
                })
            })
            .transpose()?
            .flatten();
        if let Some((stream, _)) = stream {
            // plan38 C 案（2026-08-29 实验后默认关闭）：谓词物化前裁剪在
            // TPC-H 实测负优化（1516 vs 1413ms，-7%）——TPC-H 谓词高命中
            // （Q1 l_shipdate<= 命中 98%），600 万次谓词求值成本 > 裁 2%
            // 行的物化节省；Q4/Q20 的 0 行来自 join 后过滤非 scan 谓词。
            // 谓词裁剪对低命中负载（点查类）才赚——PKS_PRED_PUSHDOWN=1
            // 显式开启（值级 diff 22✓ 语义已验证）。
            let predicates = if std::env::var("PKS_PRED_PUSHDOWN").ok().as_deref() == Some("1")
            {
                build_scan_predicates(filters, &out_fields)
            } else {
                Vec::new()
            };
            let mut plan = crate::datafusion::pks_scan_exec::PksScanExec::new_streaming(
                stream, out_fields, schema, predicates,
            )
            .with_inverted_index_selections(inv_selections.clone());
            // C-2 深化：lazy 路径剪枝发生在流消费期 → 只挂基线，
            // 由 `PksScanExec` 在流尽时结算（避免计划期读到 0 值）。
            if let Some(baseline) = gin_baseline {
                plan = plan.with_gin_prune_baseline(baseline);
            }
            // 二十五期：自适应攒批——filters 含 Like/SimilarTo（含
            // negated）时注入出口攒批 65536。like kernel 逐批 matcher
            // 构建固定成本在小批下每行摊 2~4×（Q13 实测 3.2×）；非
            // Like 谓词保持 0（剪枝/直出型的 concat 拷贝税反噬——
            // 二十四期 22 题 A/B 净输 14.6% 教训）。注意 AND 合取要
            // 展开看（Q13 的 Like 嵌在 join 条件的 And 里，DF 下推
            // 到 provider 的 filters 已是合取范式逐项，保险再剥一层）。
            let has_like = filters.iter().any(|f| {
                fn any_like(e: &datafusion::prelude::Expr, depth: usize) -> bool {
                    use datafusion::logical_expr::Expr;
                    if depth > 16 {
                        return false;
                    }
                    match e {
                        Expr::Like(_) | Expr::SimilarTo(_) => true,
                        Expr::BinaryExpr(be) if be.op == Operator::And => {
                            any_like(&be.left, depth + 1) || any_like(&be.right, depth + 1)
                        }
                        _ => false,
                    }
                }
                any_like(f, 0)
            });
            if has_like {
                plan = plan.with_batch_target(65536);
            }
            // P3（RLS lazy 通道）：归属白名单接 chunk 层裁剪（权威过滤，
            // owner hidden 列不在 Arrow schema、FilterExec 兜不到）
            if let Some(allowed) = &lazy_owner_allowed {
                plan = plan.with_owner_allowed(allowed.clone());
            }
            // plan61 P0.3-③：全局 PK 有序表声明输出序（免 SortExec）——
            // compaction/OPTIMIZE 后布局满足（块内 sorted ∧ 块间不重叠，
            // backend 判定权威）；判定失败不声明（宁可多排不可错序）。
            if let Some(pk_name) = pk_ordering_column(provider)
                && provider
                    .storage
                    .as_any()
                    .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
                    .is_some_and(|pax| pax.is_globally_pk_sorted(&provider.table))
            {
                plan = plan.with_pk_ordering(&pk_name);
            }
            return Ok(Arc::new(plan));
        }
        // lazy 源竞态消失（表被并发重开等极端情况）→ 落 eager 路径兜底
    }
    let (chunks, out_fields, out_schema) =
        if projection.is_some_and(|idx| idx.is_empty()) {
            let chunks = provider
                .storage
                .scan_keys_pruned(&provider.table, &hints)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_keys failed: {e}").into())
                })?;
            (chunks, Vec::new(), fields_to_schema(&[]))
        } else {
            let names: Vec<String> = target_fields.iter().map(|f| f.name.clone()).collect();
            // C-2（2026-10-21）：eager 路径 GIN 剪枝——PaxBackend 直调带探测
            // 版本（shell 表锁内预建 posting → 候选集行掩码）；非 PaxBackend /
            // 空探测走原 trait 路径（FilterExec 兜底）。
            let gin_probes = gin_probes_from_selections(&inv_selections);
            let chunks = if !gin_probes.is_empty()
                && let Some(pax) = provider
                    .storage
                    .as_any()
                    .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
            {
                pax.scan_columns_pruned_with_gin(&provider.table, &names, &hints, &gin_probes)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS scan_columns failed: {e}").into())
                    })?
            } else {
                provider
                    .storage
                    .scan_columns_pruned(&provider.table, &names, &hints)
                    .map_err(|e| {
                        DataFusionError::External(format!("PKS scan_columns failed: {e}").into())
                    })?
            };
            (chunks, target_fields.to_vec(), schema)
        };
    let _ = mem_projection; // 投影索引已由 projected/空投影分支消化，不再下传
    let mut plan = crate::datafusion::pks_scan_exec::PksScanExec::new(
        chunks,
        out_fields,
        out_schema,
    )
    .with_inverted_index_selections(inv_selections.clone());
    // C-2 深化：eager 路径剪枝已完成于上面的 `scan_columns_pruned_with_gin`
    // → 立即按基线差值回填候选率（EXPLAIN ANALYZE 直读）。
    if let Some(baseline) = gin_baseline {
        plan = plan.with_gin_prune_baseline(baseline);
        plan.flush_gin_prune_now();
    }
    // plan61 P0.3-③（eager 路径同款）：全局 PK 有序 ⇒ 声明输出序免 SortExec。
    if let Some(pk_name) = pk_ordering_column(provider)
        && provider
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
            .is_some_and(|pax| pax.is_globally_pk_sorted(&provider.table))
    {
        plan = plan.with_pk_ordering(&pk_name);
    }
    Ok(Arc::new(plan))
}

/// plan61 P0.3-③：可声明的 PK 列名——表有单列主键且该列在**当前投影**
/// （visible + 投影序）内才有效（不在投影 = schema 没这列，声明无处落）。
/// 返回 None = 不声明。
fn pk_ordering_column(provider: &PksTableProvider) -> Option<String> {
    let pk = provider.visible_fields.iter().find(|f| f.primary_key)?;
    Some(pk.name.clone())
}

/// plan64 切片3b：事务 overlay 路径的全 nullable schema（进行中数据缺列
/// = NULL；fields_to_schema 会按 FieldDef.nullable 声明 PK 列 non-null）。
fn nullable_schema(fields: &[FieldDef]) -> SchemaRef {
    let arrow_fields: Vec<datafusion::arrow::datatypes::Field> = fields
        .iter()
        .map(|f| {
            datafusion::arrow::datatypes::Field::new(
                &f.name,
                crate::datafusion::arrow_conv::field_type_to_arrow(&f.field_type),
                true,
            )
        })
        .collect();
    std::sync::Arc::new(Schema::new(arrow_fields))
}
