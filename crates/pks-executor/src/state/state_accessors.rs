use super::*;
impl DsqpExecutor {
    /// 获取向量存储实例映射的引用
    #[cfg(feature = "vector-search")]
    #[allow(dead_code)]
    pub fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
    }

    /// KNN SQL 桥接（plan66 S5 / BATCH-116）：某表某向量列的 store 度量名。
    ///
    /// `None` = 无 store（未写入向量 / 未启用 vector-search 编译面）——调用方
    /// （router `route_knn_stmt`）据此回退 DataFusion 精确扫，绝不把查询劫持
    /// 到不存在的索引上（历史缺陷：无 store 时 VectorSearch 返回静默空集）。
    /// 度量名与 SQL 距离操作符一一对应：`l2` / `cosine` / `inner_product`。
    pub fn vector_store_metric_name(&self, table: &str, field: &str) -> Option<&'static str> {
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::DistanceMetric;
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok()?;
            let store = stores.get(&store_key)?;
            let metric = store.lock().config().metric;
            Some(match metric {
                DistanceMetric::L2 => "l2",
                DistanceMetric::Cosine => "cosine",
                DistanceMetric::InnerProduct => "inner_product",
            })
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field);
            None
        }
    }

    /// KNN SQL 桥接 post-filter（2026-10-22）：某表某向量列的 store 行数。
    ///
    /// 用于「带 WHERE 的 KNN」两阶段変換沿用同一 store：调用方据此确定过采样
    /// 候选池上界（`ann_k = min(N, max(k*F, 底数))`），避免取超过实际行数的候选、
    /// 也避免候选池不大于 k 时做无意义的二次过滤（此时应全量精确扫）。
    /// `0` = 无 store 或空 store（调用方需回退 DataFusion 精确扫，与本文件上方
    /// `vector_store_metric_name` 的 None 语义同体系）。
    pub fn vector_store_len(&self, table: &str, field: &str) -> usize {
        #[cfg(feature = "vector-search")]
        {
            let store_key = Self::vector_store_key(table, Some(field));
            let Ok(stores) = self.vector_stores().read() else {
                return 0;
            };
            match stores.get(&store_key) {
                Some(s) => s.lock().len(),
                None => 0,
            }
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field);
            0
        }
    }

    /// KNN SQL 桥接 post-filter（2026-10-23 PoC，§14.4）：图遍历过程中就地过滤的候选产生。
    ///
    /// 复用 HNSW `search_adaptive_filtered`（`search_dabs_filtered` 同款 iterative_scan
    /// 语义：遍历时只往满足谓词的邻居降层，result 仅含通过过滤的节点），但 filter 闭包
    /// **不读向量 metadata 快照**，而是回调 `predicate(pk)` —— 由调用方读**真实当前行**
    /// 求值任意 SQL 谓词。这样免扩建 metadata schema、免补 UPDATE 同步、支持任意谓词。
    ///
    /// 与盲采路径（`knn_postfilter` 的 `VectorSearch` + 应用层过滤）互为替代：本方法只负责
    /// 「产生候选 id 列表」，精确距离重排 + 投影交回 `knn_filter_candidates` 完成，保证
    /// within-candidate 确定性与盲采路径同一实现体。
    ///
    /// `predicate` 返回 `None` 表示读行失败 / 谓词形式不支持 —— 调用方须先以
    /// `selection_columns` gate；本方法保守视为「不匹配」（false），绝不把未验证行放进候选。
    ///
    /// 返回 `Ok(None)` = 无 store / 未启用 vector-search（调用方回落盲采路径，不劫持查询）。
    pub fn knn_graph_filtered_search<F>(
        &self,
        table: &str,
        field: &str,
        query: &[f32],
        k: usize,
        predicate: F,
    ) -> PksResult<Option<Vec<i64>>>
    where
        F: Fn(i64) -> Option<bool>,
    {
        #[cfg(feature = "vector-search")]
        {
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            // parking_lot::Mutex 独占守卫；闭包内读真实行走独立 `storage` 锁，不与之嵌套。
            let guard = store.lock();
            let results = guard.search_adaptive_filtered(query, k, |id: u64, _meta: &[u8]| {
                match predicate(id as i64) {
                    Some(b) => b,
                    None => false,
                }
            });
            Ok(Some(results.into_iter().map(|r| r.id as i64).collect()))
        }
            #[cfg(not(feature = "vector-search"))]
            {
                let _ = (table, field, query, k, predicate);
                Ok(None)
            }
        }

    /// 图遍历候选产生 · 元数据过滤版（A③，2026-10-24，报告 §19.2）。
    ///
    /// 与 [`Self::knn_graph_filtered_search`] 同一 HNSW `search_adaptive_filtered`
    /// 遍历，区别只在 filter 闭包的求值来源：
    ///
    /// - **meta 命中**（该行向量 meta 含 `eq_filters` 的全部键——A①
    ///   `PKS_VECTOR_META_MIRROR` 镜像写入的行）：直接在二进制 meta 上判定
    ///   （`match_binary_meta`，与 `execute_vector_search(filters)` 同一比较器），
    ///   免逐节点 `storage.get`（隔离实测该读放大占图遍历延迟的 78%，§18.1 #2）；
    /// - **meta 缺键**（镜像开启前插入的行 / 镜像关闭期写入的行）：回调
    ///   `row_fallback(pk)` 读真实行求值——逐节点优雅降级，不产生错返。
    ///
    /// `eq_filters` 形态 = `列 → 期望值`（标量等值；`{"$in": [...]}` 数组语义由
    /// `match_binary_meta` 原生支持）。调用方须保证键不含向量列。
    ///
    /// 返回 `Ok(None)` = 无 store / 未启用 vector-search（回落盲采）。
    pub fn knn_graph_filtered_search_meta<F>(
        &self,
        table: &str,
        field: &str,
        query: &[f32],
        k: usize,
        eq_filters: &std::collections::HashMap<String, serde_json::Value>,
        row_fallback: F,
    ) -> PksResult<Option<Vec<i64>>>
    where
        F: Fn(i64) -> Option<bool>,
    {
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::meta_lookup;
            if eq_filters.is_empty() {
                return Ok(None);
            }
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            // parking_lot::Mutex 独占守卫；row_fallback 内读真实行走独立 storage 锁，
            // 不与之嵌套（与 knn_graph_filtered_search 同款纪律）。
            let guard = store.lock();
            let results = guard.search_adaptive_filtered(query, k, |id: u64, meta: &[u8]| {
                let meta_has_all_keys = eq_filters
                    .keys()
                    .all(|key| meta_lookup(meta, key.as_bytes()).is_some());
                if meta_has_all_keys {
                    crate::vector_ops::match_binary_meta(meta, eq_filters)
                } else {
                    match row_fallback(id as i64) {
                        Some(b) => b,
                        None => false,
                    }
                }
            });
            Ok(Some(results.into_iter().map(|r| r.id as i64).collect()))
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field, query, k, eq_filters, row_fallback);
            Ok(None)
        }
    }

    /// 默认 KNN postfilter 第二阶段 · 元数据过滤快路径（A④，2026-10-24，报告 §21）。
    ///
    /// 与 [`Self::knn_graph_filtered_search_meta`] 共用同一套二进制 meta 判定
    /// （`match_binary_meta` + `meta_lookup`），区别在数据源：本方法**不对图做遍历**，
    /// 而是对 ANN 已产出的候选 `ids` 逐个用内存 meta 判定等值对 `eq_filters`，
    /// 把默认路径第二阶段原本的「逐主键 `storage.get` 点查谓词列」换成**纯内存判定**，
    /// 省掉 ~200 次点查（隔离实测同形态读放大占图遍历延迟 78%，见 §18.1；默认路径
    /// 候选 ~200 行时同理是主导成本）。
    ///
    /// - meta 含 `eq_filters` 全部键：直接 `match_binary_meta` 内存判定；
    /// - meta 缺键（镜像开启前/关闭期写入的行）：回调 `row_fallback(pk)` 读真实行
    ///   走 `eval_selection` 兜底——逐候选优雅降级，不产生错返。
    ///
    /// 返回 `Ok(Some(vec))` = 过滤后的存活候选主键；`Ok(None)` = 无 store / 无法
    /// 施加 meta 过滤（调用方须回落既有 `knn_fetch_rows_until` 路径）。仅在
    /// `PKS_VECTOR_META_MIRROR` 开启且 `eq_filters` 非空时由调用方启用。
    pub fn knn_meta_filter_ids<F>(
        &self,
        table: &str,
        field: &str,
        ids: &[i64],
        eq_filters: &std::collections::HashMap<String, serde_json::Value>,
        row_fallback: F,
    ) -> PksResult<Option<Vec<i64>>>
    where
        F: Fn(i64) -> Option<bool>,
    {
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::meta_lookup;
            if eq_filters.is_empty() {
                return Ok(None);
            }
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            // parking_lot::Mutex 独占守卫；row_fallback 内读真实行走独立 storage 锁，
            // 不与之嵌套（与 knn_graph_filtered_search_meta 同款纪律）。
            let guard = store.lock();
            let mut out = Vec::with_capacity(ids.len());
            for &id in ids {
                let pass = match guard.metadata.get(&(id as u64)) {
                    Some(meta) => {
                        let has_all = eq_filters
                            .keys()
                            .all(|k| meta_lookup(meta, k.as_bytes()).is_some());
                        if has_all {
                            crate::vector_ops::match_binary_meta(meta, eq_filters)
                        } else {
                            row_fallback(id).unwrap_or(false)
                        }
                    }
                    None => row_fallback(id).unwrap_or(false),
                };
                if pass {
                    out.push(id);
                }
            }
            Ok(Some(out))
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field, ids, eq_filters, row_fallback);
            Ok(None)
        }
    }

    /// 默认 KNN postfilter 预过滤 · 元数据反向选择（②，2026-10-24，报告 §21.2）。
    ///
    /// 与 [`Self::knn_meta_filter_ids`]（顺向判定：对 ANN 已产出候选逐个判定）互补，
    /// 本方法是**反向选择**：遍历 `VectorStore::metadata`（id→meta 内存 KV），把满足
    /// 等值对 `eq_filters` 的 id 收集为候选集合返回，供 ANN 在集合内搜（`search_filtered`/
    /// `search_adaptive_filtered` 的 id 闭包）——把默认路径候选产生从「O(N/sel) 盲采」
    /// 降为「O(N) meta 全扫 + 集合内 ANN」，根除低选择性悬崖（1% sel 不再退化为全表扫）。
    ///
    /// **正确性纪律（与 A④ 同款，但反向）**：meta 缺键（镜像开启前/关闭期写入的行、
    /// 或该列未被镜像）的行，仅靠 meta 无法确认是否满足谓词 → 保守**纳入**候选集合
    /// （`pass = has_all ? match_binary_meta : true`）——宁可多让 ANN/后续
    /// `knn_filter_candidates` 行读复核，也绝不静默漏掉可能满足谓词的行（漏行=错返，
    /// 不可接受）。由此保证返回集合 ⊇ 真实满足谓词的行，召回不降。
    ///
    /// 返回 `Ok(Some(set))` = 预过滤候选 id 集合；`Ok(None)` = 无 store / 无法施加
    /// （调用方回落盲采）。仅在 `PKS_VECTOR_META_MIRROR` 开启且 `eq_filters` 非空时
    /// 由调用方启用。
    pub fn knn_meta_select_ids(
        &self,
        table: &str,
        field: &str,
        eq_filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<Option<std::collections::HashSet<i64>>> {
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::meta_lookup;
            if eq_filters.is_empty() {
                return Ok(None);
            }
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            // parking_lot::Mutex 独占守卫；meta 只读迭代，不进入 storage 写锁。
            let guard = store.lock();
            let mut out: std::collections::HashSet<i64> = std::collections::HashSet::new();
            for (&id, meta) in guard.metadata.iter() {
                let has_all = eq_filters
                    .keys()
                    .all(|k| meta_lookup(meta, k.as_bytes()).is_some());
                // 缺键行保守纳入（见文档头正确性纪律），保证返回集 ⊇ 真实命中。
                let pass = if has_all {
                    crate::vector_ops::match_binary_meta(meta, eq_filters)
                } else {
                    true
                };
                if pass {
                    out.insert(id as i64);
                }
            }
            Ok(Some(out))
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field, eq_filters);
            Ok(None)
        }
    }

    /// 默认 KNN postfilter 预过滤 · 带 id 集合约束的 ANN（②，2026-10-24，报告 §21.2）。
    ///
    /// 复用 HNSW `search_adaptive_filtered` 的 filter 闭包，把 ANN 搜索空间约束到
    /// `ids` 集合内（`|id| ids.contains(&(id as i64))`）——即 pgvector 预过滤的标准打法。
    /// 低选择性下 `ids` 极小，ANN 极快；高选择性下 `ids` 大但 O(N) meta 全扫仍轻于
    /// O(N/sel) 盲采。与盲采路径同输出形态（`Vec<i64>` 候选主键），下游 `knn_filter_candidates`
    /// 复用同一套精确距离重排 + LIMIT k。
    ///
    /// 返回 `Ok(Some(ids))` = 集合内 ANN 候选；`Ok(None)` = 无 store / 未启用
    /// vector-search（调用方回落盲采 `VectorSearch`）。
    pub fn knn_filtered_search_with_ids(
        &self,
        table: &str,
        field: &str,
        query: &[f32],
        k: usize,
        ids: &[i64],
    ) -> PksResult<Option<Vec<i64>>> {
        #[cfg(feature = "vector-search")]
        {
            if ids.is_empty() {
                return Ok(Some(Vec::new()));
            }
            let filter_set: std::collections::HashSet<i64> = ids.iter().copied().collect();
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            // 切主引擎 `search_filtered`（hybrid 策略 + search_with_ef），与
            // bench_pg_compare 641µs 快路径同源；原 `search_adaptive_filtered`
            // (DABS+Tribase 自适应引擎) 慢 ~1.5×（profile: ann_candidate 992 vs 641µs）。
            // 用 `search_filtered_lean`：跳过 metadata 采样 / 策略选择 / 优化器簿记，
            // 直连 `router.search_filtered`（图内剪枝），并消解 `expansion=k` 潜在爆炸。
            let mut guard = store.lock();
            let results = guard.search_filtered_lean(query, k, |id: u64, _meta: &[u8]| {
                filter_set.contains(&(id as i64))
            });
            Ok(Some(results.into_iter().map(|r| r.id as i64).collect()))
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field, query, k, ids);
            Ok(None)
        }
    }

    /// 无过滤直连搜索（盲采默认路径）：走主引擎 `VectorStore::search`
    /// （语义缓存 + 自调参 + `search_with_ef`），与 bench_pg_compare 641µs 快路径
    /// 同源。替代 router 原 `execute_async(DsqpRequest{VectorSearch})` 全链路往返
    /// （DSQP 派发 + 序列化 + 响应解析），消除 ~300µs 胶水开销。
    pub fn knn_search(
        &self,
        table: &str,
        field: &str,
        query: &[f32],
        k: usize,
    ) -> PksResult<Option<Vec<i64>>> {
        #[cfg(feature = "vector-search")]
        {
            let store_key = Self::vector_store_key(table, Some(field));
            let stores = self.vector_stores().read().ok();
            let Some(stores) = stores else {
                return Ok(None);
            };
            let Some(store) = stores.get(&store_key) else {
                return Ok(None);
            };
            let mut guard = store.lock();
            let results = guard.search_lean(query, k);
            Ok(Some(results.into_iter().map(|r| r.id as i64).collect()))
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, field, query, k);
            Ok(None)
        }
    }

    /// KNN SQL 桥接（plan66 S5 / BATCH-116）：按主键顺序回读行并投影。
    ///
    /// 行序 = 传入 `keys` 序（VectorSearch 的 top-k 序直接映射为 SQL ORDER BY
    /// 序）。`projection = None` 表示 `SELECT *`（输出全部 schema 列，剔除内部
    /// 主键 `_pks_uid`，与 Select 出口同口径）；`Some((源列, 输出名))` 逐项投影
    /// （覆盖 `SELECT a AS b`）。不存在的列静默跳过（与 DF 投影错误面不同——
    /// 桥接只接受已过 schema 校验的裸列，防御性兜底）。
    pub fn knn_fetch_rows(
        &self,
        table: &str,
        keys: &[i64],
        projection: Option<&[(String, String)]>,
    ) -> PksResult<Vec<HashMap<String, serde_json::Value>>> {
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(m) = self.knn_read_row(table, *key, projection)? {
                out.push(m);
            }
        }
        Ok(out)
    }

    /// 惰性变体：逐主键读取，把 `(主键, 行)` 交给 `sink`，返回 `ControlFlow::Break`
    /// 立即停止取行。
    ///
    /// 存在理由（2026-10-23）：调用方需要「行 → 候选主键」的可靠回填，而全量版
    /// `knn_fetch_rows` 遇到不存在的 key 是 `continue`，**输出个数与传入 `keys`
    /// 不再一一对应**，靠下标反查主键会错位。这里直接把主键交给调用方，从根上
    /// 消除错位。顺带的收益是可以「读到够就停」。
    pub fn knn_fetch_rows_until<F>(
        &self,
        table: &str,
        keys: &[i64],
        projection: Option<&[(String, String)]>,
        mut sink: F,
    ) -> PksResult<()>
    where
        F: FnMut(i64, HashMap<String, serde_json::Value>) -> std::ops::ControlFlow<()>,
    {
        for key in keys {
            if let Some(m) = self.knn_read_row(table, *key, projection)? {
                if sink(*key, m).is_break() {
                    break;
                }
            }
        }
        Ok(())
    }

    /// 单主键读 + 成 map。全量版与惰性版**共用同一份**「内部列剥离 + 投影」逻辑：
    /// 两份实现一旦漂移，就会出现「两条路径 SELECT * 列集不一致」的泄漏。
    fn knn_read_row(
        &self,
        table: &str,
        key: i64,
        projection: Option<&[(String, String)]>,
    ) -> PksResult<Option<HashMap<String, serde_json::Value>>> {
        let Some(arc_row) = self.storage.get(table, key)? else {
            return Ok(None);
        };
        let row = &*arc_row;
        let mut map = HashMap::new();
        match projection {
            Some(pairs) => {
                for (src, alias) in pairs {
                    if let Some(v) = row.get(src) {
                        map.insert(alias.clone(), v.to_json_value());
                    }
                }
            }
            None => {
                for (k, v) in row.iter() {
                    // 内部列一律不透出：`_pks_uid`（行代理主键）与 `_pks_owner`
                    // （归属戳）都是写入侧元数据，不是业务列。**必须**与 DataFusion
                    // 侧 `SELECT *` 的输出列集保持一致——2026-10-22 三路径对拍
                    // 实测：DF 路径两个内部列都不含，桥接此前漏剥 `_pks_owner`
                    // ⇒ SELECT * 多吐一列（属于列泄漏缺陷，非风格差异）。
                    if k == crate::uid::UID_FIELD || k == crate::auth::OWNER_FIELD {
                        continue;
                    }
                    map.insert(k.to_string(), v.to_json_value());
                }
            }
        }
        Ok(Some(map))
    }

    /// 导出 QueryTracker 学习态 + AdaptiveRouter 学习态为 JSON 值
    pub fn adaptive_state_json(&self) -> serde_json::Value {
        let (patterns, max_patterns, total_queries) = self.query_tracker.lock().snapshot();
        let mut obj = serde_json::Map::new();
        obj.insert(
            "query_tracker".into(),
            serde_json::json!({
                "patterns": patterns,
                "max_patterns": max_patterns,
                "total_queries": total_queries,
            }),
        );
        #[cfg(feature = "learned-index")]
        {
            // std RwLock：锁中毒时跳过该段（学习态是加速器不是正确性数据，降级安全）
            if let Ok(router) = self.adaptive_router.read() {
                let (features, hot_fields, threshold) = router.snapshot();
                obj.insert(
                    "adaptive_router".into(),
                    serde_json::json!({
                        "features": features,
                        "hot_fields": hot_fields,
                        "auto_optimize_threshold": threshold,
                    }),
                );
            }
        }
        serde_json::Value::Object(obj)
    }

    /// 从 JSON 文本恢复 QueryTracker + AdaptiveRouter 学习态（字段级：缺失段保持当前态）
    pub fn restore_adaptive_state(&self, text: &str) {
        let v: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "{}", pks_common::i18n::msg("B42: adaptive.json parse failed; keeping cold start", &[]));
                return;
            }
        };
        if let Some(qt) = v.get("query_tracker") {
            let patterns =
                serde_json::from_value::<HashMap<String, _>>(qt["patterns"].clone()).ok();
            let max_patterns = qt["max_patterns"].as_u64().map(|x| x as usize);
            let total_queries = qt["total_queries"].as_u64();
            if let (Some(p), Some(m), Some(t)) = (patterns, max_patterns, total_queries) {
                self.query_tracker.lock().restore(p, m, t);
            } else {
                tracing::warn!("B42: query_tracker 段形态不符，保持当前态");
            }
        }
        #[cfg(feature = "learned-index")]
        if let Some(ar) = v.get("adaptive_router") {
            let features = serde_json::from_value::<HashMap<String, _>>(ar["features"].clone()).ok();
            let hot_fields = serde_json::from_value::<HashMap<String, u64>>(ar["hot_fields"].clone()).ok();
            let threshold = ar["auto_optimize_threshold"].as_u64();
            if let (Some(f), Some(h), Some(t)) = (features, hot_fields, threshold) {
                if let Ok(mut router) = self.adaptive_router.write() {
                    router.restore(f, h, t);
                }
            } else {
                tracing::warn!("B42: adaptive_router 段形态不符，保持当前态");
            }
        }
    }

    /// 获取文本索引实例映射的引用
    #[cfg(feature = "fulltext")]
    pub fn text_indexes(&self) -> &RwLock<HashMap<String, TextPostingIndex>> {
        &self.text_indexes
    }

    /// 获取文本去重索引实例映射的引用
    pub(crate) fn dedup_indexes(&self) -> &RwLock<HashMap<String, TextDedupIndex>> {
        &self.dedup_indexes
    }

    /// 获取图流索引实例映射的引用
    #[cfg(feature = "graph")]
    pub(crate) fn graph_indexes(&self) -> &RwLock<HashMap<String, GraphStreamIndex>> {
        &self.graph_indexes
    }

    /// 获取备选索引管理器的引用
    #[cfg(feature = "learned-index")]
    pub(crate) fn alt_indexes(&self) -> &RwLock<AltIndexManager> {
        &self.alt_indexes
    }

    /// 获取 CAMAL 调优器实例映射的引用
    pub(crate) fn camal_tuners(&self) -> &RwLock<HashMap<String, CamalTuner>> {
        &self.camal_tuners
    }

    /// 获取幂等缓存的引用
    pub(crate) fn idempotency_cache(&self) -> &Arc<crate::protocol::IdempotencyCache> {
        &self.idempotency_cache
    }

    /// 获取索引重建读写锁的引用（调用方 text_hybrid_ops 需 vector-search+fulltext）
    #[cfg(all(feature = "vector-search", feature = "fulltext"))]
    pub(crate) fn index_rebuild_lock(&self) -> &RwLock<()> {
        &self.index_rebuild_lock
    }

    /// 获取知识图谱管理器的引用
    #[cfg(feature = "graph")]
    pub(crate) fn kg_graphs(&self) -> &RwLock<KgManager> {
        &self.kg_graphs
    }

    /// 获取 GraphRAG 引擎实例映射的引用
    #[cfg(feature = "graph")]
    pub(crate) fn graph_rag_engines(
        &self,
    ) -> &RwLock<HashMap<String, crate::storage::graph_rag::GraphRagEngine>> {
        &self.graph_rag_engines
    }

    /// 获取列存管理器的引用
    pub(crate) fn columnar_tables(&self) -> &RwLock<ColumnarManager> {
        &self.columnar_tables
    }

    /// 获取自动嵌入管理器的引用
    #[cfg(feature = "ai-native")]
    pub fn embed_manager(&self) -> &RwLock<crate::storage::auto_embed::AutoEmbedManager> {
        &self.embed_manager
    }

    /// 获取嵌入配置的引用
    #[cfg(feature = "ai-native")]
    pub fn embed_config(&self) -> &RwLock<crate::storage::auto_embed::EmbedConfig> {
        &self.embed_config
    }
}
