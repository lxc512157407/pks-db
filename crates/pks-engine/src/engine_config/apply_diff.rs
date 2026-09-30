use super::*;
impl PksDb {
    /// 增量 diff 应用：只对相对旧快照变化的字段调 setter，失败收集不早退
    /// 复杂度来自逐字段的 diff 比较 + setter 调用穷举（每个配置项一段）。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn apply_config_diff(&self, old: &PksConfig, new: &PksConfig) -> ConfigApplyReport {
        let mut report = ConfigApplyReport::default();
        let (b_old, b_new) = (&old.bitcask, &new.bitcask);

        if b_old.region_size_mb != b_new.region_size_mb {
            record_outcome(
                &mut report,
                "bitcask.region_size_mb",
                self.storage.set_region_size_mb(b_new.region_size_mb),
            );
        }
        if b_old.flush_interval_ms != b_new.flush_interval_ms {
            record_outcome(
                &mut report,
                "bitcask.flush_interval_ms",
                self.storage.set_flush_interval_ms(b_new.flush_interval_ms),
            );
        }
        if b_old.gc_threshold_regions != b_new.gc_threshold_regions {
            record_outcome(
                &mut report,
                "bitcask.gc_threshold_regions",
                self.storage.set_gc_threshold(b_new.gc_threshold_regions),
            );
        }
        // 加密是 (开关, provider) 复合 setter：任一变化即整体重设
        if b_old.enable_encryption != b_new.enable_encryption
            || b_old.crypto_provider != b_new.crypto_provider
        {
            record_outcome(
                &mut report,
                "bitcask.enable_encryption",
                self.storage
                    .set_encryption(b_new.enable_encryption, &b_new.crypto_provider),
            );
        }
        if b_old.enable_compression != b_new.enable_compression {
            record_outcome(
                &mut report,
                "bitcask.enable_compression",
                self.storage.set_compression(b_new.enable_compression),
            );
        }

        // security.rls_mode（plan26 阶段 2a 接线）：全局 AtomicU8 setter，
        // 读侧 rls_mode() 每次查询实时加载，热切换即时生效。
        // B 类危险热调的权限门与审计在 admin API 层（admin/config.rs），
        // 这里只负责生效，不重复设防。
        if old.security.rls_mode != new.security.rls_mode {
            match parse_rls_mode(&new.security.rls_mode) {
                Ok(mode) => record_outcome(
                    &mut report,
                    "security.rls_mode",
                    apply_rls_mode(mode),
                ),
                Err(msg) => report.failed.push(ConfigFieldFailure {
                    field: "security.rls_mode".to_string(),
                    error: msg,
                }),
            }
        }

        // hnsw.ef_search（plan26 阶段 2b）：读侧原子覆盖，只影响搜索宽度；
        // m/m0/ef_construction 等 C 类结构参数不接（见下方 unwired 段）。
        #[cfg(feature = "vector-search")]
        if old.hnsw.ef_search != new.hnsw.ef_search {
            let ef = new.hnsw.ef_search;
            let outcome = if ef == 0 {
                Err(PksError::ConfigError(format!(
                    "invalid hnsw.ef_search {ef}: must be > 0"
                )))
            } else {
                crate::storage::vector::EF_SEARCH_RUNTIME.store(
                    ef,
                    std::sync::atomic::Ordering::Relaxed,
                );
                Ok(())
            };
            record_outcome(&mut report, "hnsw.ef_search", outcome);
        }
        // bm25.k1/b（plan26 阶段 2b）：读侧原子覆盖；运行时覆盖优先于
        // auto_tune 自适应结果（管理员显式设置 > 自动调参）。
        if old.bm25.k1 != new.bm25.k1 {
            let k1 = new.bm25.k1;
            let outcome = if k1 <= 0.0 {
                Err(PksError::ConfigError(format!(
                    "invalid bm25.k1 {k1}: must be > 0"
                )))
            } else {
                crate::storage::bm25::set_runtime_k1(k1);
                Ok(())
            };
            record_outcome(&mut report, "bm25.k1", outcome);
        }

        if old.bm25.b != new.bm25.b {
            let b = new.bm25.b;
            let outcome = if !(0.0..=1.0).contains(&b) {
                Err(PksError::ConfigError(format!(
                    "invalid bm25.b {b}: must be in [0,1]"
                )))
            } else {
                crate::storage::bm25::set_runtime_b(b);
                Ok(())
            };
            record_outcome(&mut report, "bm25.b", outcome);
        }
        // semantic_cache.max_entries（plan26 阶段 2c）：读侧原子覆盖；
        // 未覆盖时基线由 λ-Tune 调参器每次搜索刷新（set_max_entries 链），
        // 管理员覆盖优先于调参基线。
        #[cfg(feature = "vector-search")]
        if old.semantic_cache.max_entries != new.semantic_cache.max_entries {
            let entries = new.semantic_cache.max_entries;
            crate::storage::vector::MAX_ENTRIES_RUNTIME.store(
                entries,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "semantic_cache.max_entries", Ok(()));
        }

        // similarity_threshold + 五学习率 + hnsw 结构参数（2026-09-05 接线）。
        // 阈值/学习率写运行时静态（构造期参数：只影响后续新建实例/条目盖章）；
        // hnsw 结构参数仅影响新建索引。
        #[cfg(feature = "vector-search")]
        if old.semantic_cache.similarity_threshold != new.semantic_cache.similarity_threshold {
            let thr = new.semantic_cache.similarity_threshold;
            let outcome = if thr > 0.0 {
                crate::storage::vector::learning_params::SIMILARITY_THRESHOLD.store(
                    thr.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                Ok(())
            } else {
                Err(PksError::ConfigError(format!(
                    "invalid semantic_cache.similarity_threshold {thr}: must be > 0"
                )))
            };
            record_outcome(&mut report, "semantic_cache.similarity_threshold", outcome);
        }
        #[cfg(feature = "vector-search")]
        if old.learning.unified_learning_rate != new.learning.unified_learning_rate
            && new.learning.unified_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::UNIFIED_LEARNING_RATE.store(
                new.learning.unified_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.unified_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.litune_learning_rate != new.learning.litune_learning_rate
            && new.learning.litune_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::LITUNE_LEARNING_RATE.store(
                new.learning.litune_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.litune_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.transql_learning_rate != new.learning.transql_learning_rate
            && new.learning.transql_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::TRANSQL_LEARNING_RATE.store(
                new.learning.transql_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.transql_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.gnn_learning_rate != new.learning.gnn_learning_rate
            && new.learning.gnn_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::GNN_LEARNING_RATE.store(
                new.learning.gnn_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.gnn_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.cache_learning_rate != new.learning.cache_learning_rate
            && new.learning.cache_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::CACHE_LEARNING_RATE.store(
                new.learning.cache_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.cache_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.m != new.hnsw.m && new.hnsw.m > 0 {
            crate::storage::vector::learning_params::HNSW_M_BUILD.store(
                new.hnsw.m,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.m(新建索引生效)", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.m0 != new.hnsw.m0 && new.hnsw.m0 > 0 {
            crate::storage::vector::learning_params::HNSW_M0_BUILD.store(
                new.hnsw.m0,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.m0(新建索引生效)", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.ef_construction != new.hnsw.ef_construction && new.hnsw.ef_construction > 0 {
            crate::storage::vector::learning_params::HNSW_EF_CONSTRUCTION_BUILD.store(
                new.hnsw.ef_construction,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.ef_construction(新建索引生效)", Ok(()));
        }

        // bitcask 批缓冲基线（2026-09-05 接线；CAMAL 激活后拥有运行时覆盖权）
        if b_old.batch_buffer_kb != b_new.batch_buffer_kb {
            record_outcome(
                &mut report,
                "bitcask.batch_buffer_kb",
                self.storage.set_batch_buffer_kb(b_new.batch_buffer_kb),
            );
        }

        // 已变化但未接线的段。区别于启动路径的"设了就 warn"：热切换只对
        // 本次实际修改过的段提醒，避免每次 PUT 都重复警告未动过的段。
        let mut h_old = old.hnsw.clone();
        h_old.ef_search = new.hnsw.ef_search;
        // m/m0/ef_construction 已接线（2026-09-05，新建索引生效）
        h_old.m = new.hnsw.m;
        h_old.m0 = new.hnsw.m0;
        h_old.ef_construction = new.hnsw.ef_construction;
        if h_old != new.hnsw {
            report
                .unwired_sections
                .push("hnsw(level_mult/dim/pq_m/search_patience 等结构参数)".to_string());
        }
        let mut bm_old = old.bm25.clone();
        bm_old.k1 = new.bm25.k1;
        bm_old.b = new.bm25.b;
        if bm_old != new.bm25 {
            report
                .unwired_sections
                .push("bm25(delta/variant)".to_string());
        }
        #[cfg(feature = "vector-search")]
        {
            let mut sc_old = old.semantic_cache.clone();
            sc_old.max_entries = new.semantic_cache.max_entries;
            // similarity_threshold 已接线（2026-09-05）
            sc_old.similarity_threshold = new.semantic_cache.similarity_threshold;
            if sc_old != new.semantic_cache {
                report
                    .unwired_sections
                    .push("semantic_cache(ttl/epsilon/reward_window 等 RL 参数)".to_string());
            }
        }
        // 三字段热改均拒绝（C 类，语义更新于 2026-09-05 接线后）：
        // tls_min_version 已接线（http.rs 协议版本协商，listener 构建期定型）；
        // actuate_whitelist 已接线（启动期注入执行器，安全边界不静默热变更）；
        // key_zeroize 由 zeroize crate 编译期决定（无运行时对象）。
        for (field, changed) in [
            (
                "security.tls_min_version",
                old.security.tls_min_version != new.security.tls_min_version,
            ),
            (
                "security.actuate_whitelist",
                old.security.actuate_whitelist != new.security.actuate_whitelist,
            ),
            (
                "security.key_zeroize",
                old.security.key_zeroize != new.security.key_zeroize,
            ),
        ] {
            if changed {
                report.failed.push(ConfigFieldFailure {
                    field: field.to_string(),
                    error: "class-C field: not hot-swappable, restart with \
                            updated config required"
                        .to_string(),
                });
            }
        }
        // cluster 段（plan26 3.3 前置核验结论）：
        // - 拓扑/身份/复制因子 = C 类结构参数：Raft 成员与 shard map 在 build 时
        //   固化（无 add_learner/change_membership 运行时变更 API，storage_peer
        //   拓扑不重算），热改明确拒绝——重启生效（改 pks.toml 后 restart）。
        // - auto_split/auto_split_threshold/auto_scale = A 类读侧开关：runtime
        //   持有 AtomicBool/AtomicU64，已有 set_auto_split/set_auto_scale setter，
        //   threshold setter 本轮补齐（原子化）。
        // - cdc_enabled/compute_local_cache = C 类：builder 时注入物（CDC manager
        //   / 本地缓存实例）运行中不可注入移除。
        // - cluster.enabled = B 类核心开关：翻转等价于单机↔分布式切换，
        //   存储路径完全不同，按 C 类处理（明确拒绝）。
        #[cfg(feature = "distributed")]
        {
            let (c_old, c_new) = (&old.cluster, &new.cluster);
            if let Some(rt) = self.distributed.as_ref() {
                if c_old.auto_split != c_new.auto_split {
                    rt.set_auto_split(c_new.auto_split);
                    record_outcome(&mut report, "cluster.auto_split", Ok(()));
                }
                if c_old.auto_split_threshold != c_new.auto_split_threshold {
                    let t = c_new.auto_split_threshold;
                    let outcome = if t == 0 {
                        Err(PksError::ConfigError(
                            "invalid cluster.auto_split_threshold: must be >= 1".into(),
                        ))
                    } else {
                        rt.set_auto_split_threshold(t);
                        Ok(())
                    };
                    record_outcome(&mut report, "cluster.auto_split_threshold", outcome);
                }
                if c_old.auto_scale != c_new.auto_scale {
                    rt.set_auto_scale(c_new.auto_scale);
                    record_outcome(&mut report, "cluster.auto_scale", Ok(()));
                }
            }
        }
        let (c_old, c_new) = (&old.cluster, &new.cluster);
        for (field, changed) in [
            (
                "cluster.enabled",
                c_old.enabled != c_new.enabled,
            ),
            (
                "cluster.nodes/local_id/replication_factor/mode",
                c_old.local_id != c_new.local_id
                    || c_old.nodes != c_new.nodes
                    || c_old.replication_factor != c_new.replication_factor
                    || c_old.mode != c_new.mode,
            ),
            (
                "cluster.cdc_enabled/compute_local_cache",
                c_old.cdc_enabled != c_new.cdc_enabled
                    || c_old.compute_local_cache != c_new.compute_local_cache,
            ),
        ] {
            if changed {
                report.failed.push(ConfigFieldFailure {
                    field: field.to_string(),
                    error: "class-C field: cluster topology/identity is fixed at \
                            build time (no runtime Raft membership change), \
                            restart with updated config required"
                        .to_string(),
                });
            }
        }
        #[cfg(not(feature = "distributed"))]
        if old.cluster != new.cluster {
            report.unwired_sections.push(
                "cluster(distributed feature not compiled)".to_string(),
            );
        }
        // audit 段（plan26 3.9 前置核验结论）：
        // - retention_days/archive_dir/gc_interval_secs = 构建期接线——
        //   retention_from_config 在引擎构造时提取并 move 进 GC 线程
        //   （audit_log.rs start_retention_gc），运行时改配置不会重启线程，
        //   归 C 类明确拒绝（否则静默假热切换：配置说 7 天、线程仍跑旧值）。
        // - enabled = writer 语义在 attach_storage 时定死；dir/fsync_interval_secs
        //   已废弃（v2 审计走内置表）。整段按 C 类处理。
        if old.audit != new.audit {
            report.failed.push(ConfigFieldFailure {
                field: "audit(retention_days/archive_dir/gc_interval_secs/enabled)"
                    .to_string(),
                error: "class-C field: audit retention GC thread params are fixed at \
                        build time (retention_from_config moves them into the GC \
                        thread), restart with updated config required"
                    .to_string(),
            });
        }
        if b_old.batch_buffer_kb != b_new.batch_buffer_kb {
            report.unwired_sections.push("bitcask.batch_buffer_kb".to_string());
        }
        // embed.cache/fallback（plan26 阶段 4.2）：cache 容量在 init_embed_manager
        // 构建期烘进 provider（RemoteProviderConfig.cache_capacity →
        // EmbedCache::with_capacity），fallback 亦无运行时 setter——按 C 类
        // unwired 处理而非 failed：正当路径是 persist 落盘 + 重启生效
        // （failed 会回退快照导致连落盘都做不到）。
        if old.embed.cache != new.embed.cache || old.embed.fallback != new.embed.fallback {
            report.unwired_sections.push(
                "embed(cache/fallback baked into provider at build time; \
                 persist + restart to apply)"
                    .to_string(),
            );
        }
        if !report.unwired_sections.is_empty() {
            tracing::warn!(
                sections = %report.unwired_sections.join(", "),
                "changed config sections not wired to runtime, this update has no effect (plan26 phase 2)"
            );
        }
        report
    }
}
