use super::*;
/// 记录单字段 setter 结果（成功进 applied，失败进 failed 不早退）
pub(crate) fn record_outcome(report: &mut ConfigApplyReport, field: &str, result: PksResult<()>) {
    match result {
        Ok(()) => report.applied.push(field.to_string()),
        Err(e) => report.failed.push(ConfigFieldFailure {
            field: field.to_string(),
            error: e.to_string(),
        }),
    }
}

/// 解析 rls_mode 配置字符串（与 main.rs 启动路径同一词表）
pub(crate) fn parse_rls_mode(s: &str) -> Result<crate::auth::RlsMode, String> {
    match s {
        "off" => Ok(crate::auth::RlsMode::Off),
        "owner" => Ok(crate::auth::RlsMode::Owner),
        "strict" => Ok(crate::auth::RlsMode::Strict),
        other => Err(format!(
            "invalid security.rls_mode '{other}': expected off | owner | strict"
        )),
    }
}

/// 应用 rls_mode 到全局开关（包一层 PksResult 以复用 record_outcome）
pub(crate) fn apply_rls_mode(mode: crate::auth::RlsMode) -> PksResult<()> {
    crate::auth::set_rls_mode(mode);
    Ok(())
}

/// 将失败字段回退为旧值，保证新快照只含实际生效的值（部分失败不分裂）
///
/// 测试可达性：集成测试（tests/plan26_config_apply_tests.rs）直接测回退语义。
/// 真实 setter 无必失败向量，部分失败路径只能靠函数级测试覆盖。
pub fn revert_failed_fields(
    new: &mut PksConfig,
    old: &PksConfig,
    failed: &[ConfigFieldFailure],
) {
    for f in failed {
        match f.field.as_str() {
            "bitcask.region_size_mb" => {
                new.bitcask.region_size_mb = old.bitcask.region_size_mb
            }
            "bitcask.flush_interval_ms" => {
                new.bitcask.flush_interval_ms = old.bitcask.flush_interval_ms
            }
            "bitcask.gc_threshold_regions" => {
                new.bitcask.gc_threshold_regions = old.bitcask.gc_threshold_regions
            }
            // 复合 setter：开关与 provider 成对回退
            "bitcask.enable_encryption" => {
                new.bitcask.enable_encryption = old.bitcask.enable_encryption;
                new.bitcask.crypto_provider = old.bitcask.crypto_provider.clone();
            }
            "bitcask.enable_compression" => {
                new.bitcask.enable_compression = old.bitcask.enable_compression
            }
            "security.rls_mode" => new.security.rls_mode = old.security.rls_mode.clone(),
            "security.tls_min_version" => {
                new.security.tls_min_version = old.security.tls_min_version.clone()
            }
            "security.actuate_whitelist" => {
                new.security.actuate_whitelist = old.security.actuate_whitelist.clone()
            }
            "security.key_zeroize" => new.security.key_zeroize = old.security.key_zeroize,
            "hnsw.ef_search" => new.hnsw.ef_search = old.hnsw.ef_search,
            "bm25.k1" => new.bm25.k1 = old.bm25.k1,
            "bm25.b" => new.bm25.b = old.bm25.b,
            "semantic_cache.max_entries" => {
                new.semantic_cache.max_entries = old.semantic_cache.max_entries
            }
            // cluster C 类拒绝字段回退（plan26 3.3）：拓扑/身份/复制因子成组回退
            "cluster.enabled" => {
                new.cluster.enabled = old.cluster.enabled;
            }
            "cluster.nodes/local_id/replication_factor/mode" => {
                new.cluster.local_id = old.cluster.local_id;
                new.cluster.nodes = old.cluster.nodes.clone();
                new.cluster.replication_factor = old.cluster.replication_factor;
                new.cluster.mode = old.cluster.mode;
            }
            "cluster.cdc_enabled/compute_local_cache" => {
                new.cluster.cdc_enabled = old.cluster.cdc_enabled;
                new.cluster.compute_local_cache = old.cluster.compute_local_cache;
            }
            _ => {}
        }
    }
}

// ────────────────── 覆盖测试（revert_failed_fields 纯函数）──────────────────

