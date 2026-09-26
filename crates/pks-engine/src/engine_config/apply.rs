use super::*;
impl PksDb {
    /// 将配置应用到存储后端（启动路径：全量应用 + `?` 早退）
    ///
    /// 仅 open_with_config 使用——"配不对就打不开"语义下早退是正确的。
    /// 运行时热切换走 apply_config_diff（增量 + 失败收集）。
    ///
    /// S1.24 死旋钮清单已清零（2026-09-05）：bm25.k1/b、hnsw.ef_search/m/m0/
    /// ef_construction、semantic_cache.max_entries/similarity_threshold、
    /// learning 五学习率、security.actuate_whitelist（执行器注入）、
    /// bitcask.batch_buffer_kb 全部接线；tls_min_version 于 http.rs 协议
    /// 版本协商生效（listener 构建期定型，热改仍 C 类拒绝）。
    pub(crate) fn apply_config(&self, config: &PksConfig) -> PksResult<()> {
        self.storage
            .set_region_size_mb(config.bitcask.region_size_mb)?;
        self.storage
            .set_flush_interval_ms(config.bitcask.flush_interval_ms)?;
        self.storage
            .set_gc_threshold(config.bitcask.gc_threshold_regions)?;
        // 🟠-24：热切换加密开关（Dashboard 配置驱动，替代 PKSDB_SECURE_RECORD 环境变量）
        self.storage.set_encryption(
            config.bitcask.enable_encryption,
            &config.bitcask.crypto_provider,
        )?;
        // 压缩开关
        self.storage
            .set_compression(config.bitcask.enable_compression)?;

        // 读路径运行时基线（2026-09-05 审计 O2：启动/热切换不对称修复）。
        // 此前这些配置只有 admin PUT 热切换（apply_config_diff）生效、重启即
        // 静默失效；现启动路径用同一批 setter 建立基线，语义与热路径一致。
        // 值未设置/越界（ef_search=0、k1<=0、b 出 [0,1]）时跳过不造新错误
        // 路径——合法性已由 open_with_config 的 config.validate() 前置把关。
        // hnsw.m/ef_construction 等结构参数无运行时 setter，仍走下方 unapplied 警告。
        #[cfg(feature = "vector-search")]
        if config.hnsw.ef_search > 0 {
            crate::storage::vector::EF_SEARCH_RUNTIME.store(
                config.hnsw.ef_search,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        if config.bm25.k1 > 0.0 {
            crate::storage::bm25::set_runtime_k1(config.bm25.k1);
        }
        if (0.0..=1.0).contains(&config.bm25.b) {
            crate::storage::bm25::set_runtime_b(config.bm25.b);
        }
        #[cfg(feature = "vector-search")]
        {
            crate::storage::vector::MAX_ENTRIES_RUNTIME.store(
                config.semantic_cache.max_entries,
                std::sync::atomic::Ordering::Relaxed,
            );
        }

        // [learning] 五学习率 + [semantic_cache].similarity_threshold + [hnsw]
        // 结构参数（2026-09-05 死旋钮接线，经 pks-vector learning_params 静态）。
        // 均为构造期参数：热切换更新静态只影响后续新建实例；hnsw 仅影响
        // 新建索引（持久化索引按文件头恢复，不受影响）。
        // ⚠️ 行为变更：[hnsw] 配置默认 ef_construction=200 vs RouterConfig
        // 历史硬编码 100——未自定义配置的用户新建索引生效值 100→200
        // （建图变慢、召回升高）。m/m0 历史值与配置默认一致，无变化。
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::learning_params as lp;
            if config.learning.unified_learning_rate > 0.0 {
                lp::UNIFIED_LEARNING_RATE.store(
                    config.learning.unified_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.litune_learning_rate > 0.0 {
                lp::LITUNE_LEARNING_RATE.store(
                    config.learning.litune_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.transql_learning_rate > 0.0 {
                lp::TRANSQL_LEARNING_RATE.store(
                    config.learning.transql_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.gnn_learning_rate > 0.0 {
                lp::GNN_LEARNING_RATE.store(
                    config.learning.gnn_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.cache_learning_rate > 0.0 {
                lp::CACHE_LEARNING_RATE.store(
                    config.learning.cache_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.semantic_cache.similarity_threshold > 0.0 {
                lp::SIMILARITY_THRESHOLD.store(
                    config.semantic_cache.similarity_threshold.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.hnsw.m > 0 {
                lp::HNSW_M_BUILD.store(config.hnsw.m, std::sync::atomic::Ordering::Relaxed);
            }
            if config.hnsw.m0 > 0 {
                lp::HNSW_M0_BUILD.store(config.hnsw.m0, std::sync::atomic::Ordering::Relaxed);
            }
            if config.hnsw.ef_construction > 0 {
                lp::HNSW_EF_CONSTRUCTION_BUILD.store(
                    config.hnsw.ef_construction,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
        }

        // [security].actuate_whitelist（2026-09-05 接线）：非空 = deny-by-default
        // 白名单注入执行器；env PKS_ACTUATE_WHITELIST 降级为未配置时的回落。
        // 启动期生效；热切换保持 C 类拒绝（安全边界不静默热变更）。
        pks_executor::actuate::set_actuate_whitelist(config.security.actuate_whitelist.clone());

        // [bitcask].batch_buffer_kb（2026-09-05 接线）：写批缓冲启动基线；
        // CAMAL 调参器激活后仍拥有运行时覆盖权（sync_camal_writer_params）。
        self.storage.set_batch_buffer_kb(config.bitcask.batch_buffer_kb)?;

        Ok(())
    }
}
