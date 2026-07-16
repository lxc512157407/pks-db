//! result_cache 语义边界测试（铁律 29 阶段 2 增补）
//!
//! 聚焦已有覆盖未明确的接口参数语义：TTL 参数、table_key 归属、空 fingerprint。

use std::time::Duration;

use crate::cache::CacheManager;
use crate::protocol::DsqpResponse;
use serial_test::serial;

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。本文件原测全局缓存语义，
// 故用测试专用共享 CacheManager + 本地 result_cache 模块垫片保持 result_cache:: 调用不变。
static SEMANTICS_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);

#[allow(non_snake_case)]
mod result_cache {
    use super::SEMANTICS_CM;
    use crate::protocol::DsqpResponse;
    use std::sync::Arc;
    use std::time::Duration;

    pub fn clear() {
        SEMANTICS_CM.clear_results();
    }
    pub fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
        SEMANTICS_CM.get_result(fp)
    }
    pub fn put(
        fp: String,
        response: DsqpResponse,
        _ttl: Option<Duration>,
        table_key: &str,
    ) -> Arc<DsqpResponse> {
        SEMANTICS_CM.put_result(fp, response, table_key)
    }
    pub fn invalidate_table(table: &str) {
        SEMANTICS_CM.invalidate_table(table);
    }
}

fn response(table: &str, operation: &str) -> DsqpResponse {
    DsqpResponse {
        table: table.to_string(),
        operation: operation.to_string(),
        ..Default::default()
    }
}

fn reset_cache() {
    result_cache::clear();
}

/// ttl=Some(Duration::ZERO) 当前不会绕过 moka 全局 TTL 立即过期。
#[test]
#[serial]
fn put_with_zero_ttl_is_still_readable_until_global_ttl_expires() {
    // Arrange
    reset_cache();
    let fp = "semantics_zero_ttl_fp";
    let table = "semantics_zero_ttl_table";

    // Act
    result_cache::put(
        fp.to_string(),
        response(table, "select"),
        Some(Duration::ZERO),
        table,
    );
    let hit = result_cache::get(fp);

    // Assert
    let cached = hit.expect("ttl 参数当前被忽略，刚写入后应可命中");
    assert_eq!(cached.table, table);
    assert_eq!(cached.operation, "select");
    reset_cache();
}

/// invalidate_table 使用 table_key 归属，而不是 DsqpResponse.table。
#[test]
#[serial]
fn invalidate_table_uses_table_key_not_response_table() {
    // Arrange
    reset_cache();
    let fp = "semantics_table_key_fp";
    let logical_table = "logical_response_table";
    let mapping_key = "executor_instance_7::logical_response_table";
    result_cache::put(
        fp.to_string(),
        response(logical_table, "select"),
        None,
        mapping_key,
    );

    // Act + Assert — response.table 不应删除该条目。
    result_cache::invalidate_table(logical_table);
    let still_present = result_cache::get(fp).expect("非 table_key 失效不应删除缓存");
    assert_eq!(still_present.table, logical_table);

    // Act + Assert — table_key 才是失效归属。
    result_cache::invalidate_table(mapping_key);
    assert!(
        result_cache::get(fp).is_none(),
        "按 table_key invalidate 后缓存应失效"
    );
    reset_cache();
}

/// 空 fingerprint 也应被一致存储、命中、按表失效。
#[test]
#[serial]
fn empty_fingerprint_roundtrips_and_invalidates_by_table_key() {
    // Arrange
    reset_cache();
    let table = "semantics_empty_fp_table";

    // Act
    result_cache::put(String::new(), response(table, "aggregate"), None, table);
    let hit = result_cache::get("");

    // Assert
    let cached = hit.expect("空 fingerprint 写入后应可命中");
    assert_eq!(cached.table, table);
    assert_eq!(cached.operation, "aggregate");

    // Act + Assert
    result_cache::invalidate_table(table);
    assert!(
        result_cache::get("").is_none(),
        "按表失效应删除空 fingerprint"
    );
    reset_cache();
}
