use super::*;
impl DsqpExecutor {
    /// 智能路由分发：按操作类型分发到对应处理器
    // B80: match 已穷尽所有 DsqpOperation 变体，`op =>` 兜底分支在当前代码中
    // 是 unreachable。但保留它是为了**向前兼容防御**：新增枚举变体时若忘记添加
    // match 分支，兜底会返回"尚未实现"错误而非编译失败，避免破坏性变更。
    // 因此保留 #[allow(unreachable_patterns)] 并在此明确记录设计意图。
    #[allow(unreachable_patterns, clippy::too_many_lines)]
    pub(crate) fn route_operation(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            // W8：批量操作复用单条路径（execute_insert 已支持 data 数组批量写入）
            DsqpOperation::BulkInsert => self.execute_insert(req)?,
            DsqpOperation::BulkUpsert => self.execute_upsert(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,

            // 事务管理
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            // B-8：子事务保存点
            DsqpOperation::Savepoint => self.execute_savepoint(req)?,
            DsqpOperation::RollbackToSavepoint => self.execute_rollback_to_savepoint(req)?,
            DsqpOperation::ReleaseSavepoint => self.execute_release_savepoint(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,

            // 向量检索
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            #[cfg(all(feature = "vector-search", feature = "fulltext"))]
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            #[cfg(all(feature = "vector-search", feature = "fulltext"))]
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,

            // Agent Memory
            #[cfg(feature = "ai-native")]
            DsqpOperation::Observe => self.execute_observe(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Remember => self.execute_remember(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Recall => self.execute_recall(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::Forget => self.execute_forget(req)?,

            // 外部动作和远程调用
            DsqpOperation::Actuate => self.execute_actuate(req)?,
            DsqpOperation::Call => self.execute_call(req)?,

            // Auto-Embed
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,
            #[cfg(feature = "ai-native")]
            DsqpOperation::AutoEmbed => self.execute_auto_embed(req)?,

            // GraphRAG
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphRagBatchSearch => self.execute_graph_rag_batch_search(req)?,

            // DiskANN
            #[cfg(feature = "vector-search")]
            DsqpOperation::DiskAnnSearch => self.execute_diskann_search(req)?,

            // v5.0: 空间索引（R-Tree）
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialBuildIndex => {
                crate::spatial_ops::execute_spatial_build_index(self, req)?
            }
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialSearch => crate::spatial_ops::execute_spatial_search(self, req)?,
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialKnn => crate::spatial_ops::execute_spatial_knn(self, req)?,
            #[cfg(feature = "spatial")]
            DsqpOperation::SpatialPersist => {
                crate::spatial_ops::execute_spatial_persist(self, req)?
            }

            // 图操作
            #[cfg(feature = "graph")]
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphMatch => self.execute_graph_match(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphKhop => self.execute_graph_khop(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphShortestPath => self.execute_graph_shortest_path(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::GraphPageRank => self.execute_graph_pagerank(req)?,

            // 知识图谱
            #[cfg(feature = "graph")]
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            #[cfg(feature = "graph")]
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,

            // 去重
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,

            // ALT-Index
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            #[cfg(feature = "learned-index")]
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,

            // CAMAL 调优
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,

            // 列存操作
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            // 十四期：DSQP 原生列式查询（谓词+GROUP BY 聚合直打 ChunkColumn，零 Arrow 边界）
            DsqpOperation::PaxQuery => self.execute_pax_query(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,

            // 备份/恢复
            DsqpOperation::Backup => self.execute_backup(req)?,
            DsqpOperation::Restore => self.execute_restore(req)?,

            // 索引维护
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorCompact => self.execute_vector_compact(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorRangeSearch => self.execute_vector_range_search(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::DedupVector => self.execute_vector_dedup(req)?,

            // v3.8 论文优化
            #[cfg(feature = "vector-search")]
            DsqpOperation::BatchVectorSearch => self.execute_batch_vector_search(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorMerge => self.execute_vector_merge(req)?,
            #[cfg(feature = "vector-search")]
            DsqpOperation::VectorStats => self.execute_vector_stats(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::CreateView => self.execute_create_view(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::DropView => self.execute_drop_view(req)?,
            #[cfg(feature = "mat-view")]
            DsqpOperation::QueryView => self.execute_query_view(req)?,
            DsqpOperation::DropTable => self.execute_drop_table(req)?,

            // Plan 10 M3：metrics 查询
            DsqpOperation::Metrics => self.execute_metrics(req)?,

            // v1.6 S3：admin 双通道（DSQP Admin + MCP admin 工具；两入口一实现）
            DsqpOperation::Admin => self.execute_admin(req)?,

            // 未实现操作
            // B80: 兜底分支返回 Err 而非 Ok(error_response)，让调用方能区分"成功执行但返回错误状态"和"操作不支持"
            op => {
                return Err(crate::error::PksError::InvalidOperation(format!(
                    "operation '{}' is not yet implemented",
                    op
                )));
            }
        })
    }
}
