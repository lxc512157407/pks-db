use super::*;
impl DsqpExecutor {
    /// 获取向量存储实例映射的引用
    #[cfg(feature = "vector-search")]
    #[allow(dead_code)]
    pub fn vector_stores(&self) -> &RwLock<HashMap<String, Arc<PLMutex<VectorStore>>>> {
        &self.vector_stores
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
