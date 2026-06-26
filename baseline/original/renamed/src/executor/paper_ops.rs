/// v3.8 璁烘枃浼樺寲鎿嶄綔鎵ц鍣?///
/// - BatchVectorSearch: GPU 鎵归噺鍚戦噺鎼滅储锛團lashANNS锛?/// - VectorMerge: HNSW 绱㈠紩鍚堝苟锛圚NSW-Merger锛?/// - CreateView / DropView / QueryView: 澧為噺鐗╁寲瑙嗗浘锛圖BSP锛?use super::DsqpExecutor;
use super::{INDEX_REBUILD_LOCK, VECTOR_STORES};
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::pks_backend::Row;
use crate::storage::vector::{VectorId, VectorStore};

use serde_json::json;
use std::collections::HashMap;

// 鈹€鈹€ 鐙珛杈呭姪鍑芥暟 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 浠庤姹備腑瑙ｆ瀽鎵归噺鍚戦噺鎼滅储鍙傛暟锛坬ueries 鍚戦噺鍒楄〃鍜?k 鍊硷級
fn parse_batch_search_params(req: &DsqpRequest) -> (Vec<Vec<f32>>, usize) {
    let queries: Vec<Vec<f32>> = req
        .data_map()
        .get("queries")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let k = req
        .data_map()
        .get("k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    (queries, k)
}

/// 瀵规瘡鏉℃煡璇㈠悜閲忔墽琛屾悳绱紝鏀堕泦鍏ㄩ儴缁撴灉琛?/// 浣跨敤 batch_search 璧?GustANN 鍒嗗尯璋冨害 + GPU 鎵归噺璁＄畻锛岃€岄潪涓茶閫愭潯
fn collect_batch_search_results(
    store: &mut VectorStore,
    queries: &[Vec<f32>],
    k: usize,
) -> Vec<HashMap<String, serde_json::Value>> {
    let batch_results = store.batch_search(queries, k);
    batch_results
        .into_iter()
        .map(|hits| {
            let mut row = HashMap::new();
            row.insert(
                "results".into(),
                json!(hits
                    .into_iter()
                    .map(|r| json!({"id": r.id, "distance": r.score}))
                    .collect::<Vec<_>>()),
            );
            row
        })
        .collect()
}

/// 鏋勫缓鍚戦噺瀛樺偍鏈壘鍒版椂鐨勯敊璇搷搴?fn batch_search_store_not_found(table: &str) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: Some(0),
        operation: "batch_vector_search".into(),
        table: table.to_string(),
        error: Some("vector store not found".into()),
        error_code: Some(DsqpErrorCode::TableNotFound),
        ..Default::default()
    }
}

/// 瑙ｆ瀽骞堕獙璇佸垱寤鸿鍥捐姹傚弬鏁帮紙view_name 鍜?view_type锛?fn parse_create_view_params(data: &HashMap<String, serde_json::Value>) -> Option<(String, String)> {
    let view_name = data
        .get("view_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if view_name.is_empty() { return None; }
    let view_type_str = data
        .get("view_type").and_then(|v| v.as_str()).unwrap_or("projection").to_string();
    Some((view_name, view_type_str))
}

/// 鏋勫缓瑙嗗浘鍙傛暟鏍￠獙澶辫触鍝嶅簲
fn invalid_view_response(table: &str, error: String) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![], total: Some(0),
        operation: "create_view".into(), table: table.to_string(),
        error: Some(error), error_code: Some(DsqpErrorCode::InvalidRequest),
        ..Default::default()
    }
}

/// 瑙ｆ瀽鑱氬悎瑙嗗浘鍙傛暟
fn parse_aggregate_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> crate::storage::materialized_view::ViewType {
    use crate::storage::materialized_view::{AggFn, ViewType};
    let field = data.get("field").and_then(|v| v.as_str()).unwrap_or("id").to_string();
    let function = match data.get("function").and_then(|v| v.as_str()).unwrap_or("count") {
        "sum" => AggFn::Sum, "avg" => AggFn::Avg, _ => AggFn::Count,
    };
    ViewType::Aggregate { field, function }
}

/// 瑙ｆ瀽瑙嗗浘绫诲瀷鍙傛暟骞舵瀯閫?ViewType
fn parse_view_type(
    data: &HashMap<String, serde_json::Value>,
) -> Option<crate::storage::materialized_view::ViewType> {
    use crate::storage::materialized_view::ViewType;
    let vt_str = data.get("view_type").and_then(|v| v.as_str()).unwrap_or("projection");
    match vt_str {
        "projection" => {
            let fields: Vec<String> = data
                .get("fields")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Projection { fields })
        }
        "filter" => {
            let condition: HashMap<String, serde_json::Value> = data
                .get("condition")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Some(ViewType::Filter { condition })
        }
        "aggregate" => Some(parse_aggregate_view_type(data)),
        _ => None,
    }
}

/// 鏋勫缓瑙嗗浘鍒涘缓鎴愬姛鍝嶅簲
fn build_view_created_response(view_name: &str, view_type_str: &str, table: &str) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("view_name".into(), json!(view_name));
    result.insert("view_type".into(), json!(view_type_str));
    result.insert("status".into(), json!("created"));
    DsqpResponse {
        status: "success".into(),
        data: vec![result], total: Some(1),
        operation: "create_view".into(), table: table.to_string(),
        error: None, error_code: None,
        ..Default::default()
    }
}

/// 鏋勫缓瑙嗗浘鍒涘缓澶辫触鍝嶅簲
fn build_view_error_response(error: String, table: &str) -> DsqpResponse {
    let mut result = HashMap::new();
    result.insert("error".into(), json!(error));
    DsqpResponse {
        status: "error".into(),
        data: vec![result], total: Some(0),
        operation: "create_view".into(), table: table.to_string(),
        error: Some(error), error_code: Some(DsqpErrorCode::InternalError),
        ..Default::default()
    }
}

/// 鏋勫缓瑙嗗浘鏌ヨ缁撴灉鍝嶅簲锛堟牴鎹粨鏋滅被鍨嬪垎鍙戯級
fn build_view_query_response(
    result: crate::storage::materialized_view::ViewQueryResult,
    table: &str,
) -> DsqpResponse {
    use crate::storage::materialized_view::ViewQueryResult;
    match result {
        ViewQueryResult::Rows(rows) => {
            let total = rows.len() as u64;
            DsqpResponse {
                status: "success".into(),
                data: rows, total: Some(total),
                operation: "query_view".into(), table: table.to_string(),
                error: None, error_code: None,
                ..Default::default()
            }
        }
        ViewQueryResult::Aggregate(agg) => DsqpResponse {
            status: "success".into(),
            data: vec![agg], total: Some(1),
            operation: "query_view".into(), table: table.to_string(),
            error: None, error_code: None,
            ..Default::default()
        },
    }
}

// 鈹€鈹€ DsqpExecutor 瀹炵幇 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

impl DsqpExecutor {
    /// 鎵归噺鍚戦噺鎼滅储锛團lashANNS, SIGMOD 2026锛?    pub fn execute_batch_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let (queries, k) = parse_batch_search_params(req);
        if queries.is_empty() {
            return Ok(DsqpResponse {
                status: "success".into(),
                data: vec![], total: Some(0),
                operation: "batch_vector_search".into(),
                table: req.table.clone(), error: None, error_code: None,
                ..Default::default()
            });
        }
        let _index_read_guard = INDEX_REBUILD_LOCK.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());
        let mut stores = VECTOR_STORES.write()
            .map_err(|e| crate::error::PksError::Internal(format!("鑾峰彇鍚戦噺绱㈠紩澶辫触: {}", e)))?;
        let store = match stores.get_mut(&store_key) {
            Some(s) => s,
            None => return Ok(batch_search_store_not_found(&req.table)),
        };
        let mut store = store.lock();
        let results = collect_batch_search_results(&mut store, &queries, k);
        Ok(DsqpResponse {
            status: "success".into(),
            data: results, total: Some(queries.len() as u64),
            operation: "batch_vector_search".into(),
            table: req.table.clone(), error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 鍚戦噺绱㈠紩鍚堝苟锛圚NSW-Merger, SIGMOD 2026锛?    ///
    /// 褰撳墠鏋舵瀯璇存槑锛?    /// execute_vector_merge 鎿嶄綔鐨勬槸 storage 灞傦紙PksBackend trait锛夛紝
    /// 鑰?HnswIndex::merge 鏄悜閲忕储寮曞眰鐨勬搷浣溿€備袱灞傚垎绂伙紝鏃犳硶鐩存帴璋冪敤 merge銆?    ///
    /// 閲囩敤 snapshot+insert 鏂瑰紡妗ユ帴涓ゅ眰锛?    /// 1. 璇婚攣鑾峰彇婧?VectorStore 鐨勫悜閲忓揩鐓?    /// 2. 鍐欓攣鑾峰彇鐩爣 VectorStore锛岄€愭潯 insert锛堢瓑浠蜂簬 HnswIndex::merge 鐨勯€愪釜 insert 璺緞锛?    ///    涓嶇洿鎺ヨ皟鐢?HnswIndex::merge 鏄洜涓?VECTOR_STORES 鏄崟涓?RwLock锛?    ///    鏃犳硶鍚屾椂鎸佹湁婧愶紙&HnswIndex锛夊拰鐩爣锛?mut HnswIndex锛夈€?    pub fn execute_vector_merge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let data = req.data_map();
        let source_table = data.get("source_table").and_then(|v| v.as_str()).unwrap_or("");
        if source_table.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![], total: Some(0),
                operation: "vector_merge".into(), table: req.table.clone(),
                error: Some("source_table is required".into()),
                error_code: Some(DsqpErrorCode::InvalidRequest),
                ..Default::default()
            });
        }
        // 娉ㄦ剰锛氬綋鍓嶈蛋閫愯 insert锛坋xecutor 灞傛棤娉曠洿鎺ヨ闂?HnswIndex::merge锛?        tracing::info!("vector merge: {} -> {}, using row-level insert", source_table, req.table);
        // 琛岀骇瀛樺偍鍚堝苟锛氭壂鎻忔簮琛?鈫?閫愯 insert 鐩爣琛紙storage 灞?/ PksBackend锛?        tracing::info!(
            "vector merge: using row-level insert (HNSW merge bridged via snapshot+insert from VECTOR_STORES)"
        );
        let source_rows = self.storage.scan(source_table)?;
        let merged_count = self.merge_source_rows(&source_rows, &req.table);

        // HNSW-Merger (SIGMOD 2026): 鍚堝苟鍚戦噺绱㈠紩灞?        let vec_merged = self.merge_vector_indices(
            source_table,
            &req.table,
            req.vector_field.as_deref(),
        );

        let mut result = HashMap::new();
        result.insert("merged_count".into(), json!(merged_count));
        result.insert("vector_index_merged".into(), json!(vec_merged));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result], total: Some(merged_count),
            operation: "vector_merge".into(), table: req.table.clone(),
            error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 閫愯灏嗘簮琛ㄦ暟鎹悎骞跺埌鐩爣琛紙浜岃繘鍒舵棆杞紝Row 鐩存帴浼犻€掞級
    fn merge_source_rows(&self, source_rows: &[Row], target_table: &str) -> u64 {
        let mut count = 0u64;
        for row in source_rows {
            let json_map: HashMap<String, serde_json::Value> = row
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                .collect();
            if self.storage.insert(target_table, row.key, json_map).is_ok() {
                count += 1;
            }
        }
        count
    }

    /// 鍚堝苟婧愯〃鍜岀洰鏍囪〃鐨勫悜閲忕储寮曪紙HNSW-Merger, SIGMOD 2026锛?    ///
    /// 閲囩敤 snapshot+insert 鏂瑰紡妗ユ帴 storage 灞傚拰鍚戦噺绱㈠紩灞傦細
    /// 1. 璇婚攣鑾峰彇婧?VectorStore 鐨勫悜閲忓揩鐓э紙鍚厓鏁版嵁锛?    /// 2. 鍐欓攣鑾峰彇鐩爣 VectorStore锛岄€愭潯 insert_raw_meta
    ///
    /// 杩欑瓑浠蜂簬 HnswIndex::merge 鐨勯€愪釜 insert 璺緞锛?    /// 鍚屾椂淇濈暀浜?VectorStore 灞傜殑 PDX/TurboQuant/BloomFilter 绛夊壇绱㈠紩鍚屾銆?    fn merge_vector_indices(
        &self,
        source_table: &str,
        target_table: &str,
        vector_field: Option<&str>,
    ) -> usize {
        let _index_write_guard = INDEX_REBUILD_LOCK.write();
        // Step 1: 璇婚攣鑾峰彇婧?VectorStore 鐨勫悜閲忓揩鐓?+ 鍏冩暟鎹?        let source_data: Vec<(VectorId, Vec<f32>, Option<Vec<u8>>)> = {
            let stores = match VECTOR_STORES.read() {
                Ok(s) => s,
                Err(_) => return 0,
            };
            let source_key = Self::vector_store_key(source_table, vector_field);
            let store = match stores.get(&source_key) {
                Some(s) => s,
                _ => return 0,
            };
            let store = store.lock();
            if store.is_empty() {
                return 0;
            }
            store
                .snapshot()
                .into_iter()
                .map(|(id, vec)| {
                    let meta = store.metadata.get(&id).cloned();
                    (id, vec, meta)
                })
                .collect()
        };

        if source_data.is_empty() {
            return 0;
        }

        tracing::info!(
            source_table = source_table,
            target_table = target_table,
            vector_count = source_data.len(),
            "HNSW-Merger: merging vector indices via snapshot+insert"
        );

        // Step 2: 鍐欓攣鑾峰彇鐩爣 VectorStore锛岄€愭潯 insert
        let mut merged = 0usize;
        if let Ok(mut stores) = VECTOR_STORES.write() {
            let target_key = Self::vector_store_key(target_table, vector_field);
            if let Some(store) = stores.get_mut(&target_key) {
                let mut store = store.lock();
                for (id, vec, meta) in source_data {
                    if store.insert_raw_meta(id, vec, meta) {
                        merged += 1;
                    }
                }
            }
        }
        merged
    }

    /// 鍒涘缓澧為噺鐗╁寲瑙嗗浘锛圖BSP, VLDB 2025锛?    pub fn execute_create_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view::{self, ViewDefinition};
        let data = req.data_map();
        let (view_name, view_type_str) = match parse_create_view_params(&data) {
            Some(p) => p,
            None => return Ok(invalid_view_response(
                &req.table, "view_name is required".into(),
            )),
        };
        let vt = match parse_view_type(&data) {
            Some(vt) => vt,
            None => return Ok(invalid_view_response(
                &req.table, format!("unknown view_type: {}", view_type_str),
            )),
        };
        let def = ViewDefinition {
            name: view_name.clone(), source_table: req.table.clone(), view_type: vt,
        };
        match materialized_view::create_view(def) {
            Ok(_) => Ok(build_view_created_response(&view_name, &view_type_str, &req.table)),
            Err(e) => Ok(build_view_error_response(e, &req.table)),
        }
    }

    /// 鍒犻櫎鐗╁寲瑙嗗浘
    pub fn execute_drop_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view;
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");
        let dropped = materialized_view::drop_view(view_name);
        let mut result = HashMap::new();
        result.insert("view_name".into(), json!(view_name));
        result.insert("dropped".into(), json!(dropped));
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result], total: Some(if dropped { 1 } else { 0 }),
            operation: "drop_view".into(), table: req.table.clone(),
            error: None, error_code: None,
            ..Default::default()
        })
    }

    /// 鏌ヨ鐗╁寲瑙嗗浘锛圤(1) 鐩存帴杩斿洖缂撳瓨缁撴灉锛?    pub fn execute_query_view(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::materialized_view;
        let data = req.data_map();
        let view_name = data.get("view_name").and_then(|v| v.as_str()).unwrap_or("");
        match materialized_view::query_view(view_name) {
            Some(result) => Ok(build_view_query_response(result, &req.table)),
            None => Ok(DsqpResponse {
                status: "error".into(),
                data: vec![], total: Some(0),
                operation: "query_view".into(), table: req.table.clone(),
                error: Some(format!("view '{}' not found", view_name)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            }),
        }
    }
}
