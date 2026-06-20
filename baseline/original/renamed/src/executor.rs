/// DSQP 鎵ц鍣?v0.3 - DSQP 璇锋眰鐩磋瘧涓哄瓨鍌ㄥ紩鎿庢搷浣?///
/// 鐮旂┒缁撹:
/// - 鎴愮啛鎶€鏈? insert_many(鎵归噺鍐欏叆80x鎻愬崌)
/// - 鍓嶆部鎶€鏈? 鎯版€х墿鍖?+ Early Termination(鍑忓皯鍙嶅簭鍒楀寲寮€閿€)
/// - 璁烘枃鎬濇兂: Min-Max鎽樿(鍓嶇疆鐭矾绌烘煡璇?
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::{PksError, PksResult};
use crate::protocol::{
    validate_request, ChangeEvent, ChangeEventType, DsqpBatchTransaction, DsqpErrorCode,
    DsqpOperation, DsqpRequest, DsqpResponse, SortDirection,
};
use crate::storage::agent_memory;
use crate::storage::bm25::{reciprocal_rank_fusion, RrfParams, TextPostingIndex};
use crate::storage::graph_stream::{self as gs, GraphStreamIndex};
use crate::storage::alt_index::{AltIndexConfig, AltIndexManager};
use crate::storage::camal_tuner::{CamalTuner, CostWeights, WorkloadProfile};
use crate::storage::kg_reasoner::{KgManager, Triple, TriplePattern, InferenceRule};
use crate::storage::columnar_store::{Aggregation, ColumnarManager, ColumnarSchema, ColumnDef, ColumnType, ColumnValue};
use crate::storage::observer::{self as obs, dispatch_event, pull_events, register_observer};
use crate::storage::pipeline::{
    self as pipe, ErrorPolicy, PipelineExecutor, PipelineStatus, PipelineStepResult,
};
use crate::storage::pks_backend::{self, StorageBackend};
use crate::storage::saga::{SagaExecutor, SagaStepResult};
use crate::storage::text_dedup::{self as dedup, OphConfig, TextDedupIndex};
use crate::storage::vector::VectorStore;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

// 鍒楀瓨杈呭姪鍑芥暟
fn column_value_to_json(v: &ColumnValue) -> Value {
    match v {
        ColumnValue::Int64(n) => json!(n),
        ColumnValue::Float64(f) => json!(f),
        ColumnValue::String(s) => json!(s),
        ColumnValue::Bool(b) => json!(b),
        ColumnValue::Null => Value::Null,
    }
}

fn json_to_column_value(v: &Value) -> ColumnValue {
    if v.is_i64() { ColumnValue::Int64(v.as_i64().unwrap()) }
    else if v.is_f64() { ColumnValue::Float64(v.as_f64().unwrap()) }
    else if v.is_boolean() { ColumnValue::Bool(v.as_bool().unwrap()) }
    else if v.is_string() { ColumnValue::String(v.as_str().unwrap().to_string()) }
    else if v.is_null() { ColumnValue::Null }
    else { ColumnValue::String(v.to_string()) }
}

fn compare_column_values(a: &ColumnValue, b: &ColumnValue) -> std::cmp::Ordering {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x.cmp(y),
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
        (ColumnValue::String(x), ColumnValue::String(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    }
}

fn column_values_equal(a: &ColumnValue, b: &ColumnValue) -> bool {
    compare_column_values(a, b) == std::cmp::Ordering::Equal
}
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

static AUTO_ID: AtomicU64 = AtomicU64::new(1);
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 鍏ㄥ眬鍚戦噺绱㈠紩绠＄悊鍣細姣忎釜琛ㄤ竴涓?VectorStore
static VECTOR_STORES: once_cell::sync::Lazy<RwLock<HashMap<String, VectorStore>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 鍏ㄥ眬 BM25 鍏ㄦ枃绱㈠紩绠＄悊鍣細姣忎釜琛ㄤ竴涓?TextPostingIndex
static TEXT_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextPostingIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 鍏ㄥ眬鏂囨湰鍘婚噸绱㈠紩绠＄悊鍣細姣忎釜琛ㄤ竴涓?TextDedupIndex
static DEDUP_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, TextDedupIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 鍏ㄥ眬鍥炬祦鎽樿绱㈠紩绠＄悊鍣細姣忎釜琛ㄤ竴涓?GraphStreamIndex
static GRAPH_INDEXES: once_cell::sync::Lazy<RwLock<HashMap<String, GraphStreamIndex>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 鍏ㄥ眬 ALT-Index 绠＄悊鍣細姣忎釜琛ㄤ竴涓?AltIndex
static ALT_INDEXES: once_cell::sync::Lazy<RwLock<AltIndexManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AltIndexManager::new()));

/// 鍏ㄥ眬 CAMAL 璋冧紭鍣細姣忎釜琛ㄤ竴涓?CamalTuner
static CAMAL_TUNERS: once_cell::sync::Lazy<RwLock<HashMap<String, CamalTuner>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 鍏ㄥ眬鐭ヨ瘑鍥捐氨绠＄悊鍣細姣忎釜琛ㄤ竴涓?KnowledgeGraph
static KG_GRAPHS: once_cell::sync::Lazy<RwLock<KgManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(KgManager::new()));

/// 鍏ㄥ眬鍒楀瓨绠＄悊鍣?static COLUMNAR_TABLES: once_cell::sync::Lazy<RwLock<ColumnarManager>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ColumnarManager::new()));

/// DSQP 鎵ц鍣?- 閫氳繃 Arc<dyn StorageBackend> 鍏变韩瀛樺偍锛屾棤闇€鐢熷懡鍛ㄦ湡
pub struct DsqpExecutor {
    storage: Arc<dyn StorageBackend>,
    max_limit: u64,
}

impl DsqpExecutor {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            max_limit: 1000,
        }
    }

    /// Extract single-table field filters from v0.5 multi-table filter format.
    /// Input:  { "users": {"age": {"$gt": 25}}, "$or": [...] }
    /// Output: { "age": {"$gt": 25} }  (field-level filters for the given table)
    fn extract_table_filters(
        filters: &HashMap<String, Value>,
        table: &str,
    ) -> HashMap<String, Value> {
        // Multi-table format: filters keyed by table name
        match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // Single-table format: filters keyed by field name
                // Only include keys that are NOT known entity table names and NOT $ operators
                filters
                    .iter()
                    .filter(|(k, _)| {
                        *k != table && !k.starts_with('$') && crate::entity::get_entity(k).is_none()
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            }
        }
    }

    /// 妫€娴?filters 涓槸鍚﹀寘鍚法琛ㄥ鍚堟煡璇紙$or/$and/$not锛?    fn has_compound_filters(filters: &HashMap<String, Value>) -> bool {
        filters
            .keys()
            .any(|k| k == "$or" || k == "$and" || k == "$not")
    }

    /// 鎵ц璺ㄨ〃澶嶅悎鏌ヨ锛?or/$and/$not锛?    ///
    /// 绛栫暐锛?    /// 1. 鎻愬彇鎵€鏈夊崟琛ㄨ繃婊ゆ潯浠讹紝鎸夎〃鍒嗙粍
    /// 2. 鎻愬彇澶嶅悎鏉′欢锛?or/$and/$not锛?    /// 3. 瀵规瘡寮犺〃鎵ц scan_filtered锛屽緱鍒拌闆嗗悎
    /// 4. 濡傛灉鏈?JOIN 闇€姹傦紝璧?JOIN 璺緞鍚堝苟
    /// 5. 搴旂敤澶嶅悎鏉′欢杩涜闆嗗悎杩愮畻锛圓ND=浜ら泦, OR=骞堕泦, NOT=宸泦锛?    fn execute_compound_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 鍒嗙鍗曡〃杩囨护鍜屽鍚堟潯浠?        let mut table_filters: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut compound_or: Option<&Value> = None;
        let mut compound_and: Option<&Value> = None;
        let mut compound_not: Option<&Value> = None;

        for (key, val) in &req.filters {
            match key.as_str() {
                "$or" => compound_or = Some(val),
                "$and" => compound_and = Some(val),
                "$not" => compound_not = Some(val),
                _ => {
                    if let Value::Object(map) = val {
                        let filters: HashMap<String, Value> =
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        table_filters.insert(key.clone(), filters);
                    }
                }
            }
        }

        // 2. 鏀堕泦鎵€鏈夋秹鍙婄殑琛紙涓昏〃 + filters/fields 寮曠敤鐨勮〃锛?        let mut all_tables: std::collections::HashSet<String> =
            std::iter::once(req.table.clone()).collect();
        for t in table_filters.keys() {
            all_tables.insert(t.clone());
        }
        for t in req.fields.keys() {
            all_tables.insert(t.clone());
        }

        // 3. 妫€娴嬫槸鍚﹂渶瑕?JOIN
        let join_tables: Vec<String> = all_tables
            .iter()
            .filter(|t| *t != &req.table)
            .cloned()
            .collect();

        if !join_tables.is_empty() {
            // 鏈?JOIN 鐨勬儏鍐碉細鍏堟墽琛?JOIN 鏌ヨ锛堜笉甯﹀鍚堟潯浠讹級锛岀劧鍚庡湪缁撴灉涓婂簲鐢ㄥ鍚堣繃婊?            return self.execute_compound_query_with_join(
                req,
                &table_filters,
                compound_or,
                compound_and,
                compound_not,
                &join_tables,
            );
        }

        // 4. 鍗曡〃澶嶅悎鏌ヨ
        self.execute_compound_query_single_table(
            req,
            &table_filters,
            compound_or,
            compound_and,
            compound_not,
        )
    }

    /// 鍗曡〃澶嶅悎鏌ヨ锛氬湪鍚屼竴寮犺〃鐨勭粨鏋滀笂搴旂敤 $or/$and/$not
    fn execute_compound_query_single_table(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
    ) -> PksResult<DsqpResponse> {
        let stf = table_filters.get(&req.table).cloned().unwrap_or_default();

        // 鎵弿涓昏〃
        let mut rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // 浣跨敤 Row 鐨?key 瀛楁浣滀负鍞竴鏍囪瘑杩涜闆嗗悎杩愮畻
        // $not: 鎺掗櫎婊¤冻鏉′欢鐨勮
        if let Some(not_val) = compound_not {
            let not_conditions = Self::parse_compound_conditions(not_val, &req.table);
            rows.retain(|row| !Self::row_matches_conditions(row, &not_conditions));
        }

        // $and: 淇濈暀鍚屾椂婊¤冻鎵€鏈夋潯浠剁粍鐨勮锛堝彇浜ら泦璇箟 鈫?閫愮粍杩囨护锛?        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    rows.retain(|row| Self::row_matches_conditions(row, &conditions));
                }
            }
        }

        // $or: 骞堕泦璇箟 鈥?鎵弿鍏ㄨ〃锛屽姣忎釜 $or 鏉′欢缁勬壘鍖归厤琛岋紝涓庡凡鏈夌粨鏋滃彇骞堕泦
        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let all_rows = self.storage.scan(&req.table)?;
                let existing_keys: std::collections::HashSet<i64> =
                    rows.iter().map(|r| r.key).collect();
                let mut or_matched = Vec::new();
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    for row in &all_rows {
                        if !existing_keys.contains(&row.key)
                            && Self::row_matches_conditions(row, &conditions)
                        {
                            or_matched.push(row.clone());
                        }
                    }
                }
                rows.extend(or_matched);
            }
        }

        // 鎺掑簭
        let total = rows.len() as u64;
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(a_val), Some(b_val)) => {
                            if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 鍒嗛〉
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 鎶曞奖 + 鎺掗櫎鏁忔劅瀛楁
        let sensitive: Vec<String> = req.sensitive.clone();
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.iter()
                    .filter(|(k, _)| {
                        if let Some(fl) = field_list {
                            if !fl.iter().any(|f| f.as_str() == *k) {
                                return false;
                            }
                        }
                        !sensitive.iter().any(|s| s.as_str() == *k)
                    })
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 甯?JOIN 鐨勫鍚堟煡璇細鍏堟墽琛?JOIN锛屽啀鍦?JOIN 缁撴灉涓婂簲鐢ㄥ鍚堣繃婊?    fn execute_compound_query_with_join(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 鏋勫缓 JOIN 鏌ヨ鐨?filters锛堜笉鍚鍚堟潯浠讹級
        let mut join_filters: HashMap<String, Value> = HashMap::new();
        for (table, filters) in table_filters {
            let map: serde_json::Map<String, Value> = filters
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            join_filters.insert(table.clone(), Value::Object(map));
        }

        // 鍒涘缓涓€涓笉甯﹀鍚堟潯浠剁殑涓存椂璇锋眰鐢ㄤ簬 JOIN
        let join_req = DsqpRequest {
            operation: req.operation.clone(),
            table: req.table.clone(),
            filters: join_filters,
            fields: req.fields.clone(),
            data: req.data.clone(),
            via: req.via.clone(),
            pagination: None, // 鍏堜笉鍒嗛〉锛屽鍚堣繃婊ゅ悗鍐嶅垎椤?            order_by: vec![], // 鍏堜笉鎺掑簭锛屽鍚堣繃婊ゅ悗鍐嶆帓搴?            sensitive: vec![],
            response_template: None,
            distinct: false,
            vector: None,
            top_k: None,
            score_threshold: None,
            aggregate: None,
            query_text: None,
            rrf_k: None,
            since: None,
            ttl: None,
            steps: Vec::new(),
            compensations: HashMap::new(),
            error_policy: None,
            on_error: Vec::new(),
            pipeline_steps: Vec::new(),
            dedup_threshold: None,
            src: None,
            dst: None,
            weight: None,
            node: None,
            key: None,
            value: None,
            tune_rounds: None,
            subject: None,
            predicate: None,
            object: None,
            predicates: None,
            max_depth: None,
            column: None,
            agg_type: None,
            filter_op: None,
            filter_value: None,
        };

        let mut response = self.execute_select_joined(&join_req, join_tables)?;

        // 鍦?JOIN 缁撴灉涓婂簲鐢ㄥ鍚堣繃婊?        // $not: 鎺掗櫎鍖归厤鐨勮
        if let Some(not_val) = compound_not {
            let conditions = Self::parse_compound_conditions_from_value(not_val);
            response
                .data
                .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
        }

        // $and: 淇濈暀鍖归厤鎵€鏈夋潯浠剁粍鐨勮
        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    response
                        .data
                        .retain(|row| Self::data_row_matches_conditions(row, &conditions));
                }
            }
        }

        // $or: 骞堕泦璇箟 鈥?瀵规瘡涓?$or 鏉′欢缁勯噸鏂版墽琛?JOIN锛屼笌宸叉湁缁撴灉鍙栧苟闆?        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let existing_fps: std::collections::HashSet<String> = response
                    .data
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|(k, v)| format!("{}:{:?}", k, v))
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .collect();
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    if let Ok(or_response) = self.execute_select_joined(&join_req, join_tables) {
                        for row in or_response.data {
                            let fp: String = row
                                .iter()
                                .map(|(k, v)| format!("{}:{:?}", k, v))
                                .collect::<Vec<_>>()
                                .join("|");
                            if !existing_fps.contains(&fp)
                                && Self::data_row_matches_conditions(&row, &conditions)
                            {
                                response.data.push(row);
                            }
                        }
                    }
                }
            }
        }

        let total = response.data.len() as u64;

        // 鎺掑簭
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                response.data.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(va_val), Some(vb_val)) => {
                            if let (Some(na), Some(nb)) = (va_val.as_f64(), vb_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            if let (Some(sa), Some(sb)) = (va_val.as_str(), vb_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 鍒嗛〉
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        response.data = response.data.into_iter().skip(offset).take(limit).collect();

        // 鎺掗櫎鏁忔劅瀛楁
        let sensitive: Vec<String> = req.sensitive.clone();
        response.data = response
            .data
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| !sensitive.contains(k))
                    .collect()
            })
            .collect();

        response.total = Some(total);
        Ok(response)
    }

    /// 浠庡鍚堟潯浠跺€间腑瑙ｆ瀽鏉′欢鍒楄〃锛堢敤浜?Row 绾у尮閰嶏級
    /// 杈撳叆: {"field": value, ...} 鎴?{"table.field": value, ...}
    fn parse_compound_conditions(
        value: &Value,
        table: &str,
    ) -> Vec<(String, crate::protocol::FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                // 鏀寔 "table.field" 鏍煎紡锛屾彁鍙栧瓧娈靛悕
                let field_name = if key.contains('.') {
                    let parts: Vec<&str> = key.splitn(2, '.').collect();
                    if parts[0] == table {
                        parts[1].to_string()
                    } else {
                        continue; // 璺宠繃鍏朵粬琛ㄧ殑瀛楁
                    }
                } else {
                    key.clone()
                };
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 浠庡鍚堟潯浠跺€间腑瑙ｆ瀽鏉′欢鍒楄〃锛堢敤浜?HashMap<String, Value> 琛屽尮閰嶏級
    /// 鏀寔 "table.field" 鏍煎紡鐨?key
    fn parse_compound_conditions_from_value(
        value: &Value,
    ) -> Vec<(String, crate::protocol::FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                // 鏀寔 "table.field" 鏍煎紡锛屾槧灏勫埌缁撴灉琛屼腑鐨?"table.field" key
                let field_name = key.clone();
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 妫€鏌?Row 鏄惁鍖归厤鏉′欢鍒楄〃锛圓ND 璇箟锛氬叏閮ㄦ弧瓒筹級
    fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, crate::protocol::FilterOp)],
    ) -> bool {
        use crate::protocol::FilterOp;
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            match op {
                FilterOp::Eq(expected) => &val == expected,
                FilterOp::Ne(expected) => &val != expected,
                FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
                FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
                FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
                FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
                FilterOp::In(values) => values.contains(&val),
                FilterOp::Nin(values) => !values.contains(&val),
                FilterOp::Like(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(false, |re| re.is_match(s))
                }
                FilterOp::NotLike(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(true, |re| !re.is_match(s))
                }
                FilterOp::IsNull(is_null) => {
                    if *is_null {
                        val.is_null()
                    } else {
                        !val.is_null()
                    }
                }
                FilterOp::Exists(exists) => {
                    if *exists {
                        !val.is_null()
                    } else {
                        val.is_null()
                    }
                }
                FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                    .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
                FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
                _ => true, // Or/And/Not 宓屽鍦?compound 灞傚鐞?            }
        })
    }

    /// 妫€鏌?HashMap<String, Value> 琛屾槸鍚﹀尮閰嶆潯浠跺垪琛紙AND 璇箟锛?    fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, crate::protocol::FilterOp)],
    ) -> bool {
        use crate::protocol::FilterOp;
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            match op {
                FilterOp::Eq(expected) => &val == expected,
                FilterOp::Ne(expected) => &val != expected,
                FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
                FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
                FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
                FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
                FilterOp::In(values) => values.contains(&val),
                FilterOp::Nin(values) => !values.contains(&val),
                FilterOp::Like(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(false, |re| re.is_match(s))
                }
                FilterOp::NotLike(pattern) => {
                    let s = val.as_str().unwrap_or("");
                    let regex_pattern = pattern.replace('%', ".*").replace('_', ".");
                    regex::Regex::new(&format!("^{}$", regex_pattern))
                        .map_or(true, |re| !re.is_match(s))
                }
                FilterOp::IsNull(is_null) => {
                    if *is_null {
                        val.is_null()
                    } else {
                        !val.is_null()
                    }
                }
                FilterOp::Exists(exists) => {
                    if *exists {
                        !val.is_null()
                    } else {
                        val.is_null()
                    }
                }
                FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                    .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
                FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
                _ => true,
            }
        })
    }

    /// 妫€娴?filters/fields 涓紩鐢ㄧ殑闈炰富琛紙闇€瑕?JOIN 鐨勮〃锛?    fn detect_join_tables(req: &DsqpRequest) -> Vec<String> {
        let mut tables = std::collections::HashSet::new();
        for key in req.filters.keys() {
            if key != &req.table
                && !key.starts_with('$')
                && crate::entity::get_entity(key).is_some()
            {
                tables.insert(key.clone());
            }
        }
        for key in req.fields.keys() {
            if key != &req.table && crate::entity::get_entity(key).is_some() {
                tables.insert(key.clone());
            }
        }
        tables.into_iter().collect()
    }

    /// 甯?JOIN 鐨?SELECT 鎵ц锛圚ash Join锛屾敮鎸佸璺筹級
    ///
    /// 娴佺▼:
    /// 1. BFS 鎵惧埌涓昏〃鈫掑悇鍏宠仈琛ㄧ殑鏈€鐭矾寰?    /// 2. 鎵弿涓昏〃
    /// 3. 瀵规瘡涓叧鑱旇〃璺緞: 閫愯烦鎵ц join key 鏀堕泦 鈫?鎵归噺鏌ユ壘 鈫?hash map 鍚堝苟
    /// 4. 鎺掑簭/鍒嗛〉/鎶曞奖
    fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        // 1. 鎵?JOIN 璺緞锛堟敮鎸?via 娑堟锛?        let paths = crate::entity::find_join_paths(&req.table, join_tables, Some(&req.via));
        for t in join_tables {
            if !paths.contains_key(t) {
                return Err(PksError::ValidationError(format!(
                    "鎵句笉鍒颁粠 {} 鍒?{} 鐨勫叧鑱旇矾寰?,
                    req.table, t
                )));
            }
        }

        // 2. 鎵弿涓昏〃
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let main_rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // 3. 鍒濆鍖栫粨鏋滐紙涓昏〃瀛楁涓嶅姞鍓嶇紑锛?        // 鏀堕泦鎵€鏈?JOIN key锛堣矾寰勭涓€璺崇殑 source_key锛夛紝纭繚瀹冧滑濮嬬粓鍖呭惈鍦ㄦ姇褰变腑
        let join_keys: std::collections::HashSet<String> = paths
            .values()
            .filter_map(|p| p.first())
            .map(|hop| hop.source_key.clone())
            .collect();
        let main_fields = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let mut result_rows: Vec<HashMap<String, Value>> = main_rows
            .iter()
            .map(|r| {
                if let Some(fields) = main_fields {
                    r.iter()
                        .filter(|(k, _)| {
                            fields.iter().any(|f| f.as_str() == *k)
                                || join_keys.iter().any(|j| j.as_str() == *k)
                        })
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                } else {
                    r.iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                }
            })
            .collect();

        // 4. 瀵规瘡涓叧鑱旇〃鎵ц Hash Join锛堟敮鎸佸璺筹級
        for target_table in join_tables {
            let path = match paths.get(target_table) {
                Some(p) => p,
                None => continue,
            };

            // 閫愯烦鎵ц锛氭瘡涓€璺充粠褰撳墠缁撴灉涓敹闆?join key 鈫?鏌ユ壘涓嬩竴璺宠〃 鈫?鍚堝苟
            for (hop_idx, hop) in path.iter().enumerate() {
                let is_last_hop = hop_idx == path.len() - 1;
                let hop_target_table = &hop.table;

                // 纭畾 join key 鍦ㄧ粨鏋滆涓殑瀛楁鍚?                // 绗竴璺筹細source_key 鏉ヨ嚜涓昏〃锛堟棤鍓嶇紑锛?                // 鍚庣画璺筹細source_key 鏉ヨ嚜涓棿琛紙甯﹀墠缂€锛?                let join_key_field = if hop_idx == 0 {
                    hop.source_key.clone()
                } else {
                    format!("{}.{}", path[hop_idx - 1].table, hop.source_key)
                };

                // 鏀堕泦褰撳墠缁撴灉涓殑 join key 鍊?                let join_values: Vec<Value> = result_rows
                    .iter()
                    .filter_map(|row| row.get(&join_key_field).cloned())
                    .collect();

                if join_values.is_empty() {
                    result_rows.clear();
                    break;
                }

                // 鎵归噺鏌ユ壘鍏宠仈琛? In(join_key) + 鐢ㄦ埛鎸囧畾鐨勮繃婊ゆ潯浠讹紙浠呮渶鍚庝竴璺冲簲鐢ㄧ敤鎴疯繃婊わ級
                let mut target_filters = HashMap::new();
                if is_last_hop {
                    target_filters = Self::extract_table_filters(&req.filters, target_table);
                }
                target_filters.insert(hop.target_key.clone(), json!({"$in": join_values}));
                let target_rows = self
                    .storage
                    .scan_filtered(hop_target_table, &target_filters)?;

                // 鏋勫缓 hash map: target_key_value 鈫?Vec<filtered_values>
                // 鏈€鍚庝竴璺充娇鐢ㄧ敤鎴锋寚瀹氱殑瀛楁锛屼腑闂磋烦淇濈暀鎵€鏈夊瓧娈?                let target_fields = if is_last_hop {
                    req.fields.get(target_table).filter(|f| !f.is_empty())
                } else {
                    None
                };
                let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();
                for row in &target_rows {
                    if let Some(val) = row.get(&hop.target_key) {
                        let filtered: HashMap<String, Value> = if let Some(fields) = target_fields {
                            row.iter()
                                .filter(|(k, _)| fields.iter().any(|f| f.as_str() == *k))
                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                .collect()
                        } else {
                            row.iter()
                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                .collect()
                        };
                        target_map
                            .entry(val.to_json_value())
                            .or_default()
                            .push(filtered);
                    }
                }

                // 鍚堝苟琛岋細鎵€鏈夊叧鑱旇〃瀛楁鍔犺〃鍚嶅墠缂€閬垮厤鍐茬獊
                let prefix_table = if is_last_hop {
                    target_table
                } else {
                    hop_target_table
                };
                let mut merged = Vec::new();
                for main_row in &result_rows {
                    if let Some(join_val) = main_row.get(&join_key_field) {
                        if let Some(matching) = target_map.get(join_val) {
                            for target_vals in matching {
                                let mut new_row = main_row.clone();
                                for (k, v) in target_vals {
                                    new_row.insert(format!("{}.{}", prefix_table, k), v.clone());
                                }
                                merged.push(new_row);
                            }
                        }
                    }
                }
                result_rows = merged;
            }

            if result_rows.is_empty() {
                break;
            }
        }

        // 5. 鎺掑簭
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                result_rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(Value::Number(na)), Some(Value::Number(nb))) => {
                            let cmp = na
                                .as_f64()
                                .unwrap_or(0.0)
                                .total_cmp(&nb.as_f64().unwrap_or(0.0));
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        (Some(Value::String(sa)), Some(Value::String(sb))) => {
                            let cmp = sa.as_str().cmp(sb.as_str());
                            if desc {
                                cmp.reverse()
                            } else {
                                cmp
                            }
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 6. 鍒嗛〉
        let total = result_rows.len() as u64;
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        result_rows = result_rows.into_iter().skip(offset).take(limit).collect();

        // 7. 鎺掗櫎鏁忔劅瀛楁 + 绉婚櫎鏈姹傜殑 JOIN key 瀛楁
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = result_rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| {
                        // 鎺掗櫎鏁忔劅瀛楁
                        if sensitive.contains(k) {
                            return false;
                        }
                        // 绉婚櫎鏈姹傜殑 JOIN key锛堜富琛ㄥ瓧娈碉紝鏃犲墠缂€锛?                        if join_keys.contains(k.as_str()) {
                            if let Some(fields) = main_fields {
                                if !fields.contains(k) {
                                    return false;
                                }
                            }
                        }
                        true
                    })
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 缂撳瓨妫€鏌ワ紙浠?select锛?        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = cache::get(&fp) {
                return Ok((*cached).clone());
            }
        }

        // 浜嬪姟鎿嶄綔鍜屽垪瀛樻搷浣滀笉闇€瑕佹鏌ュ疄浣撹〃
        if !matches!(
            req.operation,
            DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
                | DsqpOperation::ColumnarCreate | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
        ) {
            if ENTITY_GRAPH.get(&req.table).is_none() {
                return Err(PksError::TableNotFound(req.table.clone()));
            }
        }

        let response = match &req.operation {
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,
            DsqpOperation::Observe => self.execute_observe(req)?,
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            DsqpOperation::Remember => self.execute_remember(req)?,
            DsqpOperation::Recall => self.execute_recall(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            op => DsqpResponse {
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("鎿嶄綔 '{}' 灏氭湭瀹炵幇", op)),
                error_code: None,
            },
        };

        // 鍐欐搷浣滃悗娓呴櫎璇ヨ〃鐨勭紦瀛?        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            cache::invalidate_table(&req.table);
        }

        // Write event dispatch
        if matches!(
            req.operation,
            DsqpOperation::Insert | DsqpOperation::Update | DsqpOperation::Delete
        ) {
            if let Some(id) = response
                .data
                .first()
                .and_then(|d| d.get("_id").and_then(|v| v.as_i64()))
            {
                let event_type = match req.operation {
                    DsqpOperation::Insert => ChangeEventType::Insert,
                    DsqpOperation::Update => ChangeEventType::Update,
                    DsqpOperation::Delete => ChangeEventType::Delete,
                    _ => unreachable!(),
                };
                let event = ChangeEvent {
                    event_type,
                    table: req.table.clone(),
                    id: id as i64,
                    data: req.data_map(),
                    timestamp: obs::current_timestamp(),
                };
                dispatch_event(event);
            }
        }

        if req.operation == DsqpOperation::Select {
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            let arc = cache::put(fp, response, Some(Duration::from_secs(60)));
            return Ok(Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));
        }

        Ok(response)
    }

    fn execute_begin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 涓嶈兘涓虹┖".into()))?;

        self.storage.begin(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("active")),
            ])],
            total: Some(1),
            operation: "begin".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_commit(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 涓嶈兘涓虹┖".into()))?;

        self.storage.commit(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("committed")),
            ])],
            total: Some(1),
            operation: "commit".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_rollback(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let txn_id = req
            .data
            .get("transaction_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("transaction_id 涓嶈兘涓虹┖".into()))?;

        self.storage.rollback(txn_id)?;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("transaction_id".into(), json!(txn_id)),
                ("status".into(), json!("rolled_back")),
            ])],
            total: Some(1),
            operation: "rollback".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    // ========================================================================
    // v1.2: OPH 鏂囨湰鍘婚噸
    // ========================================================================

    /// 鍘婚噸妫€鏌ワ細鎻掑叆鏂囨湰骞舵娴嬫槸鍚﹁繎浼奸噸澶?    fn execute_dedup_check(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.query_text.as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .or_else(|| req.data.get("text").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("dedup_check 闇€瑕?query_text 鎴?data.content".into()))?;

        let threshold = req.dedup_threshold.unwrap_or(0.8);
        let config = OphConfig { threshold, ..OphConfig::default() };

        let mut indexes = DEDUP_INDEXES.write().unwrap();
        let index = indexes.entry(req.table.clone()).or_insert_with(|| TextDedupIndex::new(config));
        let (doc_id, is_duplicate, duplicate_of) = index.insert(text);

        let result = dedup::build_dedup_check_response(&req.table, doc_id, is_duplicate, duplicate_of);
        let map: HashMap<String, Value> = serde_json::from_value(result)
            .unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            data: vec![map],
            total: Some(1),
            operation: "dedup_check".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍘婚噸鏌ユ壘锛氭煡鎵句笌缁欏畾鏂囨湰杩戜技鐨勬枃妗?    fn execute_dedup_find(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.query_text.as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("dedup_find 闇€瑕?query_text 鎴?data.content".into()))?;

        let threshold = req.dedup_threshold.unwrap_or(0.7);
        let top_k = req.top_k.unwrap_or(10);

        let indexes = DEDUP_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let results = index.find_near_duplicates(text, threshold, top_k);
            let result = dedup::build_dedup_find_response(&req.table, &results);
            let map: HashMap<String, Value> = serde_json::from_value(result)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![HashMap::from([("count".into(), json!(0))])],
                total: Some(0),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        }
    }

    // ========================================================================
    // v1.2: Graph Stream 鎽樿
    // ========================================================================

    /// 娣诲姞鍥炬祦杈?    fn execute_graph_add_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let src = req.src.as_deref()
            .or_else(|| req.data.get("src").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_add_edge 闇€瑕?src 瀛楁".into()))?;
        let dst = req.dst.as_deref()
            .or_else(|| req.data.get("dst").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_add_edge 闇€瑕?dst 瀛楁".into()))?;
        let weight = req.weight
            .or_else(|| req.data.get("weight").and_then(|v| v.as_u64()))
            .unwrap_or(1);

        let mut indexes = GRAPH_INDEXES.write().unwrap();
        let index = indexes.entry(req.table.clone()).or_insert_with(GraphStreamIndex::with_default);
        index.add_edge(src, dst, weight);

        let result = gs::build_add_edge_response(&req.table, src, dst, weight);
        let map: HashMap<String, Value> = serde_json::from_value(result)
            .unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            data: vec![map],
            total: Some(1),
            operation: "graph_add_edge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鏌ヨ鍥炬祦杈?    fn execute_graph_query_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let src = req.src.as_deref()
            .or_else(|| req.data.get("src").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_edge 闇€瑕?src".into()))?;
        let dst = req.dst.as_deref()
            .or_else(|| req.data.get("dst").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_edge 闇€瑕?dst".into()))?;

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_edge(src, dst);
            let resp = gs::build_edge_query_response(&req.table, &result);
            let map: HashMap<String, Value> = serde_json::from_value(resp)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "graph_query_edge".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_query_edge".into(),
                table: req.table.clone(),
                error: Some("鍥炬祦绱㈠紩涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 鏌ヨ鑺傜偣搴︽暟
    fn execute_graph_query_degree(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let node = req.node.as_deref()
            .or_else(|| req.data.get("node").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_degree 闇€瑕?node".into()))?;

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_degree(node);
            let resp = gs::build_degree_query_response(&req.table, &result);
            let map: HashMap<String, Value> = serde_json::from_value(resp)
                .unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                data: vec![map],
                total: Some(1),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_query_degree".into(),
                table: req.table.clone(),
                error: Some("鍥炬祦绱㈠紩涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 鑾峰彇 Top-K 鑺傜偣
    fn execute_graph_top_nodes(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let top_k = req.top_k.unwrap_or(10);

        let indexes = GRAPH_INDEXES.read().unwrap();
        if let Some(index) = indexes.get(&req.table) {
            let results = index.top_nodes(top_k);
            let maps: Vec<HashMap<String, Value>> = results.iter().map(|r| {
                let resp = gs::build_degree_query_response(&req.table, r);
                serde_json::from_value(resp).unwrap_or_default()
            }).collect();
            let total = maps.len() as u64;
            Ok(DsqpResponse {
                data: maps,
                total: Some(total),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: Some("鍥炬祦绱㈠紩涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // ALT-Index 鎿嶄綔 (v1.3)
    // ========================================================================

    /// 鏋勫缓 ALT-Index锛氬皢 data 涓殑閿€煎鎵归噺鎻掑叆绱㈠紩
    fn execute_alt_index_build(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let max_error = req.data.get("max_error")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;

        let config = AltIndexConfig {
            max_error,
            use_art_fallback: true,
        };

        let mut indexes = ALT_INDEXES.write().unwrap();
        let idx = indexes.get_or_create(&req.table, config);

        // 浠?data 涓彁鍙栭敭鍊煎
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    if let (Some(k), Some(v)) = (map.get("key").and_then(|v| v.as_i64()),
                                                   map.get("value").and_then(|v| v.as_u64())) {
                        idx.insert(k, v as usize);
                    }
                }
            }
        }

        // 涔熸敮鎸佸崟涓?key/value
        if let (Some(k), Some(v)) = (req.key, req.value) {
            idx.insert(k, v);
        }

        idx.build();

        let stats = idx.stats();
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("segments".into(), json!(stats.num_segments)),
                ("keys".into(), json!(stats.num_keys)),
            ])],
            total: Some(1),
            operation: "alt_index_build".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// ALT-Index 鏌ヨ
    fn execute_alt_index_lookup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let key = req.key.ok_or_else(|| {
            PksError::ValidationError("key 瀛楁涓嶈兘涓虹┖".into())
        })?;

        let mut indexes = ALT_INDEXES.write().unwrap();
        if let Some(idx) = indexes.get_mut(&req.table) {
            match idx.lookup(key) {
                Some(value) => Ok(DsqpResponse {
                    data: vec![HashMap::from([
                        ("key".into(), json!(key)),
                        ("value".into(), json!(value)),
                    ])],
                    total: Some(1),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                }),
                None => Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: Some(format!("閿?{} 鏈壘鍒?, key)),
                    error_code: None,
                }),
            }
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_lookup".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// ALT-Index 缁熻淇℃伅
    fn execute_alt_index_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let indexes = ALT_INDEXES.read().unwrap();
        if let Some(idx) = indexes.get(&req.table) {
            let stats = idx.stats();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("num_segments".into(), json!(stats.num_segments)),
                    ("num_keys".into(), json!(stats.num_keys)),
                    ("learned_hits".into(), json!(stats.learned_hits)),
                    ("art_hits".into(), json!(stats.art_hits)),
                    ("learned_ratio".into(), json!(format!("{:.2}%", stats.learned_ratio * 100.0))),
                ])],
                total: Some(1),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: Some("ALT-Index 涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // CAMAL 鑷姩璋冧紭鎿嶄綔 (v1.3)
    // ========================================================================

    /// 鎵ц CAMAL 鑷姩璋冧紭
    fn execute_camal_tune(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rounds = req.tune_rounds.unwrap_or(3);

        // 浠庤姹備腑鎻愬彇宸ヤ綔璐熻浇鍙傛暟锛屾垨浣跨敤榛樿鍊?        let wl = WorkloadProfile {
            write_ratio: req.data.get("write_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5),
            read_ratio: req.data.get("read_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.4),
            range_ratio: req.data.get("range_ratio")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.1),
            data_size: req.data.get("data_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(1024 * 1024 * 1024),
            key_size: req.data.get("key_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(16) as u32,
            value_size: req.data.get("value_size")
                .and_then(|v| v.as_u64())
                .unwrap_or(256) as u32,
        };

        let weights = CostWeights {
            write_weight: req.data.get("write_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            read_weight: req.data.get("read_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0),
            space_weight: req.data.get("space_weight")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.3),
        };

        let mut tuners = CAMAL_TUNERS.write().unwrap();
        let tuner = tuners.entry(req.table.clone())
            .or_insert_with(|| CamalTuner::new(wl, weights));

        let result = tuner.auto_tune(rounds);
        let best = tuner.best_params();
        let summary = tuner.summary();

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("size_ratio".into(), json!(best.size_ratio)),
                ("compaction_style".into(), json!(best.compaction_style.to_string())),
                ("memtable_size_mb".into(), json!(best.memtable_size / (1024 * 1024))),
                ("block_size_kb".into(), json!(best.block_size / 1024)),
                ("bloom_bits_per_key".into(), json!(best.bloom_bits_per_key)),
                ("improvement_pct".into(), json!(format!("{:.1}%", result.improvement_pct))),
                ("configs_explored".into(), json!(summary.configs_explored)),
                ("rounds".into(), json!(summary.rounds)),
            ])],
            total: Some(1),
            operation: "camal_tune".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鑾峰彇 CAMAL 璋冧紭鐘舵€?    fn execute_camal_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let tuners = CAMAL_TUNERS.read().unwrap();
        if let Some(tuner) = tuners.get(&req.table) {
            let summary = tuner.summary();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("rounds".into(), json!(summary.rounds)),
                    ("configs_explored".into(), json!(summary.configs_explored)),
                    ("best_cost".into(), json!(format!("{:.4}", summary.best_cost))),
                    ("best_size_ratio".into(), json!(summary.best_params.size_ratio)),
                    ("best_compaction".into(), json!(summary.best_params.compaction_style.to_string())),
                    ("best_memtable_mb".into(), json!(summary.best_params.memtable_size / (1024 * 1024))),
                ])],
                total: Some(1),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "camal_status".into(),
                table: req.table.clone(),
                error: Some("CAMAL 璋冧紭鍣ㄤ笉瀛樺湪锛岃鍏堟墽琛?camal_tune".into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // 鐭ヨ瘑鍥捐氨鎺ㄧ悊寮曟搸鎿嶄綔 (v1.4 鈥?Atom)
    // ========================================================================

    /// 娣诲姞涓夊厓缁勫埌鐭ヨ瘑鍥捐氨
    fn execute_kg_add_triple(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let predicate = req.predicate.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicate 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let object = req.object.as_deref().ok_or_else(|| {
            PksError::ValidationError("object 瀛楁涓嶈兘涓虹┖".into())
        })?;

        let mut graphs = KG_GRAPHS.write().unwrap();
        let graph = graphs.get_or_create(&req.table);

        // 涔熸敮鎸佷粠 data.entries 鎵归噺娣诲姞
        let mut added = 0;
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    let s = map.get("subject").and_then(|v| v.as_str()).unwrap_or(subject);
                    let p = map.get("predicate").and_then(|v| v.as_str()).unwrap_or(predicate);
                    let o = map.get("object").and_then(|v| v.as_str()).unwrap_or(object);
                    if graph.add_triple(Triple::new(s, p, o)) {
                        added += 1;
                    }
                }
            }
        }

        // 娣诲姞鍗曚釜涓夊厓缁?        if graph.add_triple(Triple::new(subject, predicate, object)) {
            added += 1;
        }

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("added".into(), json!(added)),
            ])],
            total: Some(added as u64),
            operation: "kg_add_triple".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鏌ヨ鐭ヨ瘑鍥捐氨涓夊厓缁?    fn execute_kg_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let pattern = TriplePattern {
            subject: req.subject.clone(),
            predicate: req.predicate.clone(),
            object: req.object.clone(),
        };

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let triples = graph.query(&pattern);
            let count = triples.len();
            let data: Vec<HashMap<String, Value>> = triples.iter().map(|t| {
                HashMap::from([
                    ("subject".into(), json!(t.subject)),
                    ("predicate".into(), json!(t.predicate)),
                    ("object".into(), json!(t.object)),
                ])
            }).collect();

            Ok(DsqpResponse {
                data,
                total: Some(count as u64),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: Some("鐭ヨ瘑鍥捐氨涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 璺緞鎺ㄧ悊鏌ヨ
    fn execute_kg_path_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let predicates_str = req.predicates.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicates 瀛楁涓嶈兘涓虹┖锛堥€楀彿鍒嗛殧璋撹瘝閾撅級".into())
        })?;
        let predicates: Vec<String> = predicates_str.split(',').map(|s| s.trim().to_string()).collect();

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let targets = graph.path_query(subject, &predicates);

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("path".into(), json!(predicates.join("鈫?))),
                    ("targets".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: Some("鐭ヨ瘑鍥捐氨涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 浼犻€掗棴鍖呮帹鐞?    fn execute_kg_transitive_closure(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let predicate = req.predicate.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicate 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let max_depth = req.max_depth.unwrap_or(10);

        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            let closure = graph.transitive_closure(subject, predicate, max_depth);
            let targets: Vec<String> = closure.into_iter().collect();

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("predicate".into(), json!(format!("{}*", predicate))),
                    ("closure".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                    ("max_depth".into(), json!(max_depth)),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: Some("鐭ヨ瘑鍥捐氨涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 鍓嶅悜鎺ㄧ悊锛堝簲鐢ㄦ墍鏈夎鍒欐帹瀵兼柊涓夊厓缁勶級
    fn execute_kg_forward_reason(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut graphs = KG_GRAPHS.write().unwrap();
        if let Some(graph) = graphs.get_mut(&req.table) {
            // 涔熸敮鎸佷粠璇锋眰娣诲姞瑙勫垯
            if let Some(rules) = req.data.get("rules").and_then(|v| v.as_array()) {
                for rule_val in rules {
                    if let Ok(rule) = serde_json::from_value::<InferenceRule>(rule_val.clone()) {
                        graph.add_rule(rule);
                    }
                }
            }

            let derived = graph.forward_reason();
            let stats = graph.stats();

            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("derived_triples".into(), json!(derived)),
                    ("total_triples".into(), json!(stats.num_triples)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                ])],
                total: Some(derived as u64),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: Some("鐭ヨ瘑鍥捐氨涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    /// 鑾峰彇鐭ヨ瘑鍥捐氨缁熻淇℃伅
    fn execute_kg_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let graphs = KG_GRAPHS.read().unwrap();
        if let Some(graph) = graphs.get(&req.table) {
            let stats = graph.stats();
            Ok(DsqpResponse {
                data: vec![HashMap::from([
                    ("num_triples".into(), json!(stats.num_triples)),
                    ("num_entities".into(), json!(stats.num_entities)),
                    ("num_predicates".into(), json!(stats.num_predicates)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                    ("queries_processed".into(), json!(stats.queries_processed)),
                ])],
                total: Some(1),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
            })
        } else {
            Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: Some("鐭ヨ瘑鍥捐氨涓嶅瓨鍦?.into()),
                error_code: None,
            })
        }
    }

    // ========================================================================
    // 鍒楀瓨寮曟搸鎿嶄綔 (v2.0 鈥?L3)
    // ========================================================================

    /// 鍒涘缓鍒楀瓨琛?    fn execute_columnar_create(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let columns_data = req.data.get("columns").and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.columns 涓嶈兘涓虹┖".into()))?;

        let mut columns = Vec::new();
        for col_val in columns_data {
            if let Some(map) = col_val.as_object() {
                let name = map.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let col_type = match map.get("type").and_then(|v| v.as_str()).unwrap_or("string") {
                    "int64" | "i64" => ColumnType::Int64,
                    "float64" | "f64" => ColumnType::Float64,
                    "bool" => ColumnType::Bool,
                    _ => ColumnType::String,
                };
                let nullable = map.get("nullable").and_then(|v| v.as_bool()).unwrap_or(true);
                columns.push(ColumnDef { name, col_type, nullable });
            }
        }

        let schema = ColumnarSchema {
            table_name: req.table.clone(),
            columns,
        };
        let num_cols = schema.columns.len();

        let mut tables = COLUMNAR_TABLES.write().unwrap();
        tables.create_table(schema);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("created".into(), json!(true)),
                ("columns".into(), json!(num_cols)),
            ])],
            total: Some(1),
            operation: "columnar_create".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨鎻掑叆鏁版嵁
    fn execute_columnar_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows_data = req.data.get("rows").and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.rows 涓嶈兘涓虹┖".into()))?;

        let mut tables = COLUMNAR_TABLES.write().unwrap();
        let table = tables.get_table_mut(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        for row_val in rows_data {
            if let Some(map) = row_val.as_object() {
                let mut row = HashMap::new();
                for (k, v) in map {
                    let cv = if v.is_i64() {
                        ColumnValue::Int64(v.as_i64().unwrap())
                    } else if v.is_f64() {
                        ColumnValue::Float64(v.as_f64().unwrap())
                    } else if v.is_boolean() {
                        ColumnValue::Bool(v.as_bool().unwrap())
                    } else if v.is_string() {
                        ColumnValue::String(v.as_str().unwrap().to_string())
                    } else if v.is_null() {
                        ColumnValue::Null
                    } else {
                        ColumnValue::String(v.to_string())
                    };
                    row.insert(k.clone(), cv);
                }
                table.insert_row(row);
            }
        }

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("inserted".into(), json!(rows_data.len())),
                ("total_rows".into(), json!(table.row_count())),
            ])],
            total: Some(rows_data.len() as u64),
            operation: "columnar_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨鎵弿
    fn execute_columnar_scan(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into())
        })?;

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        let values = table.scan_column(col_name);
        let top_k = req.top_k.unwrap_or(100) as usize;
        let data: Vec<HashMap<String, Value>> = values.iter().take(top_k).map(|v| {
            HashMap::from([("value".into(), column_value_to_json(v))])
        }).collect();

        Ok(DsqpResponse {
            data,
            total: Some(values.len() as u64),
            operation: "columnar_scan".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨鑱氬悎
    fn execute_columnar_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let agg_type = req.agg_type.as_deref().ok_or_else(|| {
            PksError::ValidationError("agg_type 瀛楁涓嶈兘涓虹┖ (count/sum/avg/min/max/count_distinct)".into())
        })?;

        let agg = match agg_type {
            "count" => Aggregation::Count,
            "count_non_null" => Aggregation::CountNonNull,
            "sum" => Aggregation::Sum,
            "avg" => Aggregation::Avg,
            "min" => Aggregation::Min,
            "max" => Aggregation::Max,
            "count_distinct" => Aggregation::CountDistinct,
            _ => return Err(PksError::ValidationError(format!("鏈煡鑱氬悎绫诲瀷: {}", agg_type))),
        };

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        let result = table.aggregate(col_name, &agg);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("aggregation".into(), json!(agg_type)),
                ("value".into(), result.map(|v| column_value_to_json(&v)).unwrap_or(Value::Null)),
            ])],
            total: Some(1),
            operation: "columnar_aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨杩囨护鎵弿
    fn execute_columnar_filter(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let filter_op = req.filter_op.as_deref().ok_or_else(|| {
            PksError::ValidationError("filter_op 涓嶈兘涓虹┖ ($gt/$lt/$eq/$gte/$lte/$ne)".into())
        })?;
        let filter_val = req.filter_value.as_ref()
            .ok_or_else(|| PksError::ValidationError("filter_value 涓嶈兘涓虹┖".into()))?;

        let target: ColumnValue = json_to_column_value(filter_val);

        let tables = COLUMNAR_TABLES.read().unwrap();
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        let matched = match filter_op {
            "$gt" => table.filter_scan(col_name, |v| compare_column_values(v, &target) == std::cmp::Ordering::Greater),
            "$lt" => table.filter_scan(col_name, |v| compare_column_values(v, &target) == std::cmp::Ordering::Less),
            "$eq" => table.filter_scan(col_name, |v| column_values_equal(v, &target)),
            "$gte" => table.filter_scan(col_name, |v| compare_column_values(v, &target) != std::cmp::Ordering::Less),
            "$lte" => table.filter_scan(col_name, |v| compare_column_values(v, &target) != std::cmp::Ordering::Greater),
            "$ne" => table.filter_scan(col_name, |v| !column_values_equal(v, &target)),
            _ => return Err(PksError::ValidationError(format!("鏈煡杩囨护杩愮畻绗? {}", filter_op))),
        };

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("filter_op".into(), json!(filter_op)),
                ("matched_count".into(), json!(matched.len())),
                ("matched_rows".into(), json!(matched)),
            ])],
            total: Some(matched.len() as u64),
            operation: "columnar_filter".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // v0.5: 璺ㄨ〃 $or/$and/$not 澶嶅悎鏌ヨ璧颁笓鐢ㄨ矾寰?        if Self::has_compound_filters(&req.filters) {
            return self.execute_compound_query(req);
        }

        // v0.5 Plan Cache: check pattern fingerprint for cached plan
        let pattern_fp = cache::pattern_fingerprint(
            &req.operation.to_string(),
            &req.table,
            &req.filters,
            &req.fields,
        );
        let cached_plan = cache::get_plan(&pattern_fp);

        // JOIN 妫€娴嬶細filters/fields 寮曠敤浜嗛潪涓昏〃 鈫?璧?JOIN 璺緞
        let join_tables = if let Some(ref plan) = cached_plan {
            if plan.is_join {
                plan.involved_tables
                    .iter()
                    .filter(|t| *t != &req.table)
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                vec![]
            }
        } else {
            Self::detect_join_tables(req)
        };

        if !join_tables.is_empty() {
            let response = self.execute_select_joined(req, &join_tables)?;
            // Cache the plan (join pattern)
            if cached_plan.is_none() {
                let involved: Vec<String> = std::iter::once(req.table.clone())
                    .chain(join_tables.iter().cloned())
                    .collect();
                cache::put_plan(
                    pattern_fp,
                    cache::CachedQueryPlan {
                        join_paths: HashMap::new(), // paths computed inside execute_select_joined
                        involved_tables: involved,
                        is_join: true,
                        is_pk_equality: false,
                        pk_value: None,
                    },
                );
            }
            return Ok(response);
        }

        // v0.5: Extract single-table filters from multi-table filter format
        let single_table_filters = Self::extract_table_filters(&req.filters, &req.table);

        // P0: 涓婚敭鐐规煡鐭矾 鈥?妫€娴嬩富閿瓑鍊兼潯浠讹紝鐩存帴璋冪敤 storage.get 閬垮厤 scan_filtered
        if !single_table_filters.is_empty() && req.order_by.is_empty() && !req.distinct {
            if let Some(entity) = crate::entity::get_entity(&req.table) {
                if let Some(pk) = entity.primary_key() {
                    if pk.field_type == crate::entity::FieldType::I64 {
                        if let Some(pk_val) = single_table_filters.get(&pk.name) {
                            if let Some(key) = pk_val.as_i64() {
                                // 鏃犻澶栬繃婊ゆ潯浠舵椂鎵嶈蛋鐭矾
                                let has_extra = single_table_filters.len() > 1;
                                if !has_extra {
                                    let row = self.storage.get(&req.table, key)?;
                                    let total = row.is_some() as u64;
                                    let sensitive: &Vec<String> = &req.sensitive;
                                    let field_list =
                                        req.fields.get(&req.table).filter(|f| !f.is_empty());
                                    let data: Vec<HashMap<String, Value>> = row
                                        .iter()
                                        .map(|row| {
                                            row.iter()
                                                .filter(|(k, _)| {
                                                    // 鎶曞奖锛氬彧淇濈暀鎸囧畾瀛楁
                                                    if let Some(fl) = field_list {
                                                        if !fl.iter().any(|f| f == *k) {
                                                            return false;
                                                        }
                                                    }
                                                    // 鏁忔劅瀛楁杩囨护
                                                    !sensitive.iter().any(|s| s.as_str() == *k)
                                                })
                                                .map(|(k, v)| (k.to_string(), v.to_json_value()))
                                                .collect()
                                        })
                                        .collect();
                                    return Ok(DsqpResponse {
                                        data,
                                        total: Some(total),
                                        operation: "select".into(),
                                        table: req.table.clone(),
                                        error: None,
                                        error_code: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // Use scan_filtered for Field Index optimization; scan_projected for projection optimization
        let projected_fields = req
            .fields
            .get(&req.table)
            .filter(|f| !f.is_empty())
            .cloned();
        let used_scan_projected = single_table_filters.is_empty() && projected_fields.is_some();
        let rows = if single_table_filters.is_empty() {
            if let Some(ref fields) = projected_fields {
                self.storage.scan_projected(&req.table, fields)?
            } else {
                self.storage.scan(&req.table)?
            }
        } else {
            self.storage
                .scan_filtered(&req.table, &single_table_filters)?
        };
        // TTL 杩囨护锛氳烦杩囧凡杩囨湡鏁版嵁
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let mut rows = rows;
        let total = rows.len() as u64;

        // 鎺掑簭
        if !req.order_by.is_empty() {
            for order in &req.order_by {
                let desc = order.direction == SortDirection::Desc;
                rows.sort_by(|a, b| {
                    let va = a.get(&order.field);
                    let vb = b.get(&order.field);
                    match (va, vb) {
                        (Some(a_val), Some(b_val)) => {
                            // 灏濊瘯鏁板€兼瘮杈?                            if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                                let cmp = na.total_cmp(&nb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            // 灏濊瘯瀛楃涓叉瘮杈?                            if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                                let cmp = sa.cmp(sb);
                                return if desc { cmp.reverse() } else { cmp };
                            }
                            std::cmp::Ordering::Equal
                        }
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
        }

        // 鍒嗛〉锛圗arly Termination: skip + take锛?        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(self.max_limit) as usize;
        rows = rows.into_iter().skip(offset).take(limit).collect();

        // 鎶曞奖锛坰can_projected 宸插仛杩囨姇褰卞垯璺宠繃锛?        if !used_scan_projected {
            rows = pks_backend::project_fields(rows, &req.fields, &req.table);
        }

        // DISTINCT 鍘婚噸
        if req.distinct {
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| {
                let fp: String = row
                    .iter()
                    .map(|(k, v)| format!("{}:{:?}", k, v.to_json_value()))
                    .collect::<Vec<_>>()
                    .join("|");
                seen.insert(fp)
            });
        }

        // 鎺掗櫎鏁忔劅瀛楁
        let sensitive: Vec<String> = req.sensitive.clone();
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter(|(k, _)| !sensitive.contains(k))
                    .map(|(k, v)| (k, v.to_json_value()))
                    .collect()
            })
            .collect();

        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let rows = req.data_array();
        let mut results = Vec::new();

        for row_data in &rows {
            let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
            let mut values = HashMap::new();
            values.insert("id".into(), json!(key));
            for (field, val) in row_data {
                values.insert(field.clone(), val.clone());
            }
            self.storage.insert(&req.table, key, values.clone())?;

            // 娉ㄥ唽 TTL
            if let Some(ttl_secs) = req.ttl {
                if ttl_secs > 0 {
                    cache::register_ttl(&req.table, key, ttl_secs);
                }
            }

            // 鑷姩绱㈠紩鍚戦噺鏁版嵁
            Self::index_vector_if_present(&req.table, key, &values);
            // 鑷姩绱㈠紩鏂囨湰鏁版嵁鍒?BM25
            Self::index_text_if_present(&req.table, key, &values);

            results.push(values);
        }

        let total = results.len() as u64;
        Ok(DsqpResponse::ok("insert", &req.table, results, Some(total)))
    }

    /// DSQP Upsert锛氬瓨鍦ㄥ垯鏇存柊锛屼笉瀛樺湪鍒欐彃鍏?    ///
    /// 閫昏緫锛?    ///   1. 鏍规嵁 filters 鏌ユ壘鍖归厤琛?    ///   2. 鎵惧埌 鈫?update
    ///   3. 鏈壘鍒?鈫?insert
    ///   4. 杩斿洖 upsert_action: "inserted" | "updated"
    fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let existing = if stf.is_empty() {
            vec![]
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            let key = existing[0].key;
            let data_map = req.data_map();
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());

            if has_operators {
                self.storage.update_atomic(&req.table, key, &data_map)?;
            } else {
                self.storage.update(&req.table, key, data_map)?;
            }

            let mut updated = Vec::new();
            if let Some(new_row) = self.storage.get(&req.table, key)? {
                let mut row: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                row.insert("upsert_action".into(), json!("updated"));
                updated.push(row);
            }

            updated
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        // TTL 杩囨护锛氳烦杩囧凡杩囨湡鏁版嵁
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let mut updated = Vec::new();
        let data_map = req.data_map();
        for row in rows {
            let has_operators = data_map
                .values()
                .any(|v| crate::protocol::parse_update_operation(v).is_some());
            if has_operators {
                self.storage.update_atomic(&req.table, row.key, &data_map)?;
            } else {
                self.storage.update(&req.table, row.key, data_map.clone())?;
            }
            if let Some(new_row) = self.storage.get(&req.table, row.key)? {
                updated.push(
                    (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect(),
                );
            }
        }
        let total = updated.len() as u64;
        Ok(DsqpResponse {
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let stf = Self::extract_table_filters(&req.filters, &req.table);
        // Safety: if user provided filters but we couldn't parse any, refuse to delete all
        if !req.filters.is_empty() && stf.is_empty() {
            return Ok(DsqpResponse {
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some("filters provided but no matching conditions parsed".into()),
                error_code: None,
            });
        }
        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };
        // TTL 杩囨护锛氳烦杩囧凡杩囨湡鏁版嵁
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !cache::has_ttl(&req.table, row.key) || !cache::is_expired(&req.table, row.key)
            })
            .collect();
        let count = rows.len();
        for row in rows {
            self.storage.delete(&req.table, row.key)?;
        }
        Ok(DsqpResponse {
            data: vec![],
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    // ========================================================================
    // 鍚戦噺鎼滅储
    // ========================================================================

    /// 鍚戦噺鎼滅储锛氬湪鎸囧畾琛ㄧ殑鍚戦噺绱㈠紩涓悳绱?top-K 鏈€杩戦偦
    ///
    /// 璇锋眰鏍煎紡锛?    /// - operation: VectorSearch
    /// - table: 鐩爣琛ㄥ悕
    /// - vector: 鏌ヨ鍚戦噺 [f32]
    /// - top_k: 杩斿洖鏁伴噺锛堥粯璁?10锛?    /// - score_threshold: 璺濈闃堝€硷紙鍙€夛級
    ///
    /// Insert 鏃跺鏋?data 鍖呭惈 "$vector" 瀛楁锛屼細鑷姩绱㈠紩鍒板悜閲忓瓨鍌?    fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = match &req.vector {
            Some(v) => v,
            None => {
                return Err(PksError::ValidationError(
                    "VectorSearch 闇€瑕?vector 瀛楁".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);
        let threshold = req.score_threshold;

        let stores = VECTOR_STORES.read().unwrap();
        let store = match stores.get(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "VectorSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
        };

        let results = store.search(query, k);
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .filter(|r| threshold.map_or(true, |t| r.score <= t))
            .map(|r| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(r.id));
                row.insert("_score".into(), json!(r.score));
                if let Some(meta) = store.get_metadata(r.id) {
                    row.insert("_metadata".into(), json!(meta));
                }
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍦?Insert 鏃惰嚜鍔ㄦ娴嬪苟绱㈠紩鍚戦噺鏁版嵁
    /// 濡傛灉 data 涓寘鍚?"$vector" 瀛楁锛圴ec<f32>锛夛紝鑷姩瀛樺叆鍚戦噺绱㈠紩
    fn index_vector_if_present(table: &str, key: i64, data: &HashMap<String, Value>) {
        let vector_val = match data.get("$vector") {
            Some(v) => v,
            None => return,
        };

        let vector: Vec<f32> = match vector_val.as_array() {
            Some(arr) => arr
                .iter()
                .filter_map(|v| v.as_f64().map(|f| f as f32))
                .collect(),
            None => return,
        };

        if vector.is_empty() {
            return;
        }

        let dim = vector.len();
        let meta = data
            .get("$vector_meta")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mut stores = VECTOR_STORES.write().unwrap();
        let store = stores
            .entry(table.to_string())
            .or_insert_with(|| VectorStore::new(dim));
        store.insert(key as u64, vector, meta);
    }

    /// 鍦?Insert 鏃惰嚜鍔ㄦ娴嬪苟绱㈠紩鏂囨湰鏁版嵁鍒?BM25
    /// 濡傛灉 data 涓寘鍚?"$text" 瀛楁锛圫tring锛夛紝鑷姩瀛樺叆 BM25 鍊掓帓绱㈠紩
    fn index_text_if_present(table: &str, key: i64, data: &HashMap<String, Value>) {
        // Check common text field names: $text, content, text, body, description
        let text_val = data
            .get("$text")
            .or_else(|| data.get("content"))
            .or_else(|| data.get("text"))
            .or_else(|| data.get("body"))
            .or_else(|| data.get("description"));
        let text_val = match text_val {
            Some(v) => v,
            None => return,
        };

        let text = match text_val.as_str() {
            Some(s) => s,
            None => return,
        };

        if text.is_empty() {
            return;
        }

        let mut indexes = TEXT_INDEXES.write().unwrap();
        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(TextPostingIndex::new);
        idx.insert_doc(key as u64, text);
    }

    /// DSQP TextSearch锛欱M25 鍏ㄦ枃妫€绱?    ///
    /// 璇锋眰鏍煎紡锛?    /// - operation: TextSearch
    /// - table: 鐩爣琛ㄥ悕
    /// - query_text: 鏌ヨ鏂囨湰
    /// - top_k: 杩斿洖鏁伴噺锛堥粯璁?10锛?    fn execute_text_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = match &req.query_text {
            Some(t) => t,
            None => {
                return Err(PksError::ValidationError(
                    "TextSearch 闇€瑕?query_text 瀛楁".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);

        let mut indexes = TEXT_INDEXES.write().unwrap();
        let idx = match indexes.get_mut(&req.table) {
            Some(s) => s,
            None => {
                return Ok(DsqpResponse {
                    data: vec![],
                    total: Some(0),
                    operation: "TextSearch".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                })
            }
        };

        let results = idx.search(query, k);
        let data: Vec<HashMap<String, Value>> = results
            .into_iter()
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "TextSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP HybridSearch锛欱M25 + HNSW 鈫?RRF 娣峰悎铻嶅悎鎼滅储
    ///
    /// 璇锋眰鏍煎紡锛?    /// - operation: HybridSearch
    /// - table: 鐩爣琛ㄥ悕
    /// - query_text: 鏂囨湰鏌ヨ锛圔M25锛?    /// - vector: 鏌ヨ鍚戦噺锛圚NSW锛?    /// - top_k: 杩斿洖鏁伴噺锛堥粯璁?10锛?    /// - rrf_k: RRF 鍙傛暟 k锛堥粯璁?60锛?    fn execute_hybrid_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query_text = match &req.query_text {
            Some(t) => t,
            None => {
                return Err(PksError::ValidationError(
                    "HybridSearch 闇€瑕?query_text 瀛楁".into(),
                ))
            }
        };

        let query_vector = match &req.vector {
            Some(v) => v,
            None => {
                return Err(PksError::ValidationError(
                    "HybridSearch 闇€瑕?vector 瀛楁".into(),
                ))
            }
        };

        let k = req.top_k.unwrap_or(10);
        let rrf_k = req.rrf_k.unwrap_or(60);

        // 1. BM25 绋€鐤忔绱?        let sparse = {
            let mut indexes = TEXT_INDEXES.write().unwrap();
            match indexes.get_mut(&req.table) {
                Some(idx) => idx.search(query_text, k * 3),
                None => vec![],
            }
        };

        // 2. HNSW 绋犲瘑妫€绱?        let dense: Vec<(u64, f32)> = {
            let stores = VECTOR_STORES.read().unwrap();
            match stores.get(&req.table) {
                Some(store) => store
                    .search(query_vector, k * 3)
                    .into_iter()
                    .map(|r| (r.id, r.score))
                    .collect(),
                None => vec![],
            }
        };

        // 3. RRF 铻嶅悎
        let rrf_params = RrfParams {
            k: rrf_k,
            ..Default::default()
        };
        let fused = reciprocal_rank_fusion(&sparse, &dense, &rrf_params);

        // 4. 鏋勫缓鍝嶅簲
        let data: Vec<HashMap<String, Value>> = fused
            .into_iter()
            .take(k)
            .map(|(id, score)| {
                let mut row = HashMap::new();
                row.insert("_id".into(), json!(id));
                row.insert("_score".into(), json!(score));
                row
            })
            .collect();

        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "HybridSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Observe: register observer (Push mode)
    fn execute_observe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = req.table.clone();
        let ts = obs::current_timestamp();
        register_observer(&table, move |_event| {});
        let mut data = HashMap::new();
        data.insert("subscription_id".into(), json!(ts));
        data.insert("table".into(), json!(table));
        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "observe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Subscribe: pull events since timestamp (Pull mode)
    fn execute_subscribe(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let since = req.since.unwrap_or(0);
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit as usize)
            .unwrap_or(100);
        let events = pull_events(&req.table, since, limit);
        let data: Vec<HashMap<String, Value>> = events
            .iter()
            .map(|e| {
                let mut row = HashMap::new();
                row.insert(
                    "event_type".into(),
                    json!(match e.event_type {
                        ChangeEventType::Insert => "insert",
                        ChangeEventType::Update => "update",
                        ChangeEventType::Delete => "delete",
                    }),
                );
                row.insert("table".into(), json!(e.table));
                row.insert("id".into(), json!(e.id));
                row.insert("data".into(), json!(e.data));
                row.insert("timestamp".into(), json!(e.timestamp));
                row
            })
            .collect();
        let total = data.len() as u64;
        let _next_since = events.last().map(|e| e.timestamp).unwrap_or(since);
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "subscribe".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Remember锛欰I Agent 璁板繂瀛樺偍
    ///
    /// 鐭湡璁板繂锛堟湁 ttl锛夛細瀛樺叆鏅€氳〃 + 娉ㄥ唽 TTL
    /// 闀挎湡璁板繂锛堟棤 ttl锛夛細瀛樺叆鏅€氳〃 + 鑷姩 BM25/Vector 绱㈠紩
    fn execute_remember(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let content = req
            .data_map()
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if content.is_empty() {
            return Err(PksError::ValidationError(
                "remember content 涓嶈兘涓虹┖".into(),
            ));
        }

        // 鍒涘缓璁板繂鏉＄洰
        let memory_type = if req.ttl.is_some() {
            agent_memory::MemoryType::ShortTerm
        } else {
            agent_memory::MemoryType::LongTerm
        };

        let importance = req
            .data_map()
            .get("importance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.5) as f32;

        let mem =
            agent_memory::create_memory(&content, memory_type.clone(), importance, req.data_map());

        // 瀛樺叆鏅€氳〃锛堝鐢?insert 閫昏緫锛?        let key = AUTO_ID.fetch_add(1, Ordering::SeqCst) as i64;
        let mut values = HashMap::new();
        values.insert("id".into(), json!(mem.id));
        values.insert("content".into(), json!(content));
        values.insert(
            "memory_type".into(),
            json!(match memory_type {
                agent_memory::MemoryType::ShortTerm => "short_term",
                agent_memory::MemoryType::LongTerm => "long_term",
            }),
        );
        values.insert("importance".into(), json!(importance));

        self.storage.insert(&req.table, key, values.clone())?;

        // 娉ㄥ唽 TTL锛堝鏋滄槸鐭湡璁板繂锛?        if let Some(ttl_secs) = req.ttl {
            crate::cache::register_ttl(&req.table, key, ttl_secs);
        }

        // 鑷姩绱㈠紩鏂囨湰锛堥暱鏈熻蹇嗭級
        if memory_type == agent_memory::MemoryType::LongTerm {
            Self::index_text_if_present(&req.table, key, &values);
        }

        Ok(DsqpResponse::ok(
            "remember",
            &req.table,
            vec![values],
            Some(1),
        ))
    }

    /// DSQP Recall锛欰I Agent 璁板繂妫€绱?    ///
    /// 鍩轰簬 query_text 杩涜 BM25 鏂囨湰妫€绱?+ 閲嶈鎬ф帓搴?    fn execute_recall(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.query_text.as_deref().unwrap_or("");
        let top_k = req.top_k.unwrap_or(10);

        // 澶嶇敤 text_search 妫€绱?        let search_req = DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: req.table.clone(),
            query_text: Some(query.to_string()),
            top_k: Some(top_k),
            ..Default::default()
        };

        match self.execute_text_search(&search_req) {
            Ok(mut resp) => {
                resp.operation = "recall".into();
                // 瀵圭粨鏋滄寜閲嶈鎬ф帓搴?                resp.data.sort_by(|a, b| {
                    let imp_a = a.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let imp_b = b.get("importance").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    imp_b
                        .partial_cmp(&imp_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                Ok(resp)
            }
            Err(_) => {
                // TextSearch 涓嶅彲鐢ㄦ椂閫€鍖栦负 select
                let fallback = DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: req.table.clone(),
                    pagination: Some(crate::protocol::Pagination {
                        limit: top_k as u64,
                        offset: 0,
                    }),
                    ..Default::default()
                };
                let mut resp = self.execute_select(&fallback)?;
                resp.operation = "recall".into();
                Ok(resp)
            }
        }
    }

    /// DSQP Saga锛氳法琛ㄤ簨鍔＄紪鎺掓墽琛?    ///
    /// 鎸夐『搴忔墽琛?steps 涓殑姣忎釜鎿嶄綔锛屽け璐ユ椂閫嗗簭鎵ц compensations
    fn execute_saga(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() {
            return Err(PksError::ValidationError("saga 姝ラ涓嶈兘涓虹┖".into()));
        }

        let mut step_results = Vec::new();
        let mut completed_names: Vec<String> = Vec::new();

        // 鎸夐『搴忔墽琛屾瘡涓楠?        for step in &req.steps {
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            match self.execute(&step_req) {
                Ok(resp) => {
                    let rows_affected = resp.total.unwrap_or(0);
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: true,
                        rows_affected,
                        error: None,
                    });
                    completed_names.push(step.name.clone());
                }
                Err(e) => {
                    let error_msg = e.to_string();
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: false,
                        rows_affected: 0,
                        error: Some(error_msg.clone()),
                    });

                    // 澶辫触锛氶€嗗簭鎵ц琛ュ伩
                    let mut compensation_results = Vec::new();
                    for comp_name in completed_names.iter().rev() {
                        if let Some(comp) = req.compensations.get(comp_name) {
                            let comp_req = DsqpRequest {
                                operation: Self::parse_operation(&comp.operation),
                                table: comp.table.clone(),
                                data: Value::Object(comp.data.clone().into_iter().collect()),
                                filters: comp.filters.clone(),
                                ..Default::default()
                            };
                            match self.execute(&comp_req) {
                                Ok(_) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: true,
                                        rows_affected: 1,
                                        error: None,
                                    });
                                }
                                Err(comp_err) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: false,
                                        rows_affected: 0,
                                        error: Some(comp_err.to_string()),
                                    });
                                }
                            }
                        }
                    }

                    let result = SagaExecutor::failure_with_compensation(
                        step_results,
                        step.name.clone(),
                        error_msg,
                        compensation_results,
                    );

                    let mut data = HashMap::new();
                    data.insert("saga_status".into(), json!("compensated"));
                    data.insert("total_steps".into(), json!(result.total_steps));
                    data.insert("completed_steps".into(), json!(result.completed_steps));
                    data.insert("failed_step".into(), json!(result.failed_step));
                    data.insert("error".into(), json!(result.error));
                    data.insert("compensated".into(), json!(result.compensated));
                    data.insert(
                        "step_results".into(),
                        serde_json::to_value(&result.step_results).unwrap_or(json!([])),
                    );

                    return Ok(DsqpResponse {
                        data: vec![data],
                        total: Some(1),
                        operation: "saga".into(),
                        table: req.table.clone(),
                        error: Some(result.error.clone().unwrap_or_default()),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
            }
        }

        // 鍏ㄩ儴鎴愬姛
        let result = SagaExecutor::success(step_results);

        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("completed"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("compensated".into(), json!(false));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );

        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// DSQP Pipeline锛氬伐浣滄祦缂栨帓鎵ц
    ///
    /// 鎸夐『搴忔墽琛屾楠わ紝鏀寔鏉′欢璺敱銆佸惊鐜€侀噸璇曞拰閿欒澶勭悊
    fn execute_pipeline(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() && req.on_error.is_empty() {
            return Err(PksError::ValidationError("pipeline 姝ラ涓嶈兘涓虹┖".into()));
        }

        let policy = req
            .error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast);

        let mut step_results = Vec::new();
        let mut context: HashMap<String, Value> = HashMap::new();

        // 鎵ц涓绘楠?        for step in &req.pipeline_steps {
            // 鏉′欢妫€鏌?            if let Some(ref cond) = step.when {
                if !PipelineExecutor::evaluate_condition(cond, &context) {
                    step_results.push(PipelineStepResult {
                        name: step.name.clone(),
                        success: false,
                        skipped: true,
                        rows_affected: 0,
                        attempts: 0,
                        error: None,
                        output: vec![],
                    });
                    continue;
                }
            }

            // 鏋勫缓姝ラ璇锋眰
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            // 鎵ц锛堝惈閲嶈瘯锛?            let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
            let mut attempts = 0;
            let mut last_error = None;

            for _ in 0..max_attempts {
                attempts += 1;
                match self.execute(&step_req) {
                    Ok(resp) => {
                        let output: Vec<Value> = resp.data.iter().map(|row| json!(row)).collect();

                        let step_result = PipelineStepResult {
                            name: step.name.clone(),
                            success: true,
                            skipped: false,
                            rows_affected: resp.total.unwrap_or(0),
                            attempts,
                            error: None,
                            output: output.clone(),
                        };

                        // 鏇存柊涓婁笅鏂囷紙渚涘悗缁楠ゅ紩鐢級
                        context.insert(
                            step.name.clone(),
                            json!({
                                "success": true,
                                "rows_affected": resp.total.unwrap_or(0),
                                "output": output,
                            }),
                        );

                        step_results.push(step_result);
                        last_error = None;
                        break;
                    }
                    Err(e) => {
                        last_error = Some(e.to_string());
                    }
                }
            }

            // 妫€鏌ユ槸鍚﹀け璐?            if let Some(error) = last_error {
                let step_result = PipelineStepResult {
                    name: step.name.clone(),
                    success: false,
                    skipped: false,
                    rows_affected: 0,
                    attempts,
                    error: Some(error.clone()),
                    output: vec![],
                };

                context.insert(
                    step.name.clone(),
                    json!({
                        "success": false,
                        "error": error,
                    }),
                );

                step_results.push(step_result);

                if policy == ErrorPolicy::FailFast {
                    // 鎵ц on_error 澶勭悊鍣?                    let mut error_triggered = false;
                    for error_step in &req.on_error {
                        let error_req = DsqpRequest {
                            operation: Self::parse_operation(&error_step.operation),
                            table: error_step.table.clone(),
                            data: Value::Object(error_step.data.clone().into_iter().collect()),
                            filters: error_step.filters.clone(),
                            ..Default::default()
                        };
                        if self.execute(&error_req).is_ok() {
                            error_triggered = true;
                        }
                    }

                    let result = PipelineExecutor::failure(
                        step_results,
                        step.name.clone(),
                        error,
                        error_triggered,
                    );

                    return Ok(DsqpResponse {
                        data: vec![self.pipeline_result_to_data(&result)],
                        total: Some(1),
                        operation: "pipeline".into(),
                        table: req.table.clone(),
                        error: result.error.clone(),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
                // Continue 绛栫暐锛氳烦杩囧け璐ユ楠ょ户缁墽琛?            }
        }

        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            data: vec![self.pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 灏?PipelineResult 杞崲涓?HashMap
    fn pipeline_result_to_data(
        &self,
        result: &crate::storage::pipeline::PipelineResult,
    ) -> HashMap<String, Value> {
        let mut data = HashMap::new();
        data.insert(
            "pipeline_status".into(),
            json!(match result.status {
                PipelineStatus::Completed => "completed",
                PipelineStatus::Failed => "failed",
                PipelineStatus::PartiallyCompleted => "partially_completed",
            }),
        );
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("failed_step".into(), json!(result.failed_step));
        data.insert("error".into(), json!(result.error));
        data.insert(
            "error_handler_triggered".into(),
            json!(result.error_handler_triggered),
        );
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        data
    }

    /// 灏嗘搷浣滃瓧绗︿覆瑙ｆ瀽涓?DsqpOperation
    fn parse_operation(op: &str) -> DsqpOperation {
        match op.to_lowercase().as_str() {
            "select" => DsqpOperation::Select,
            "insert" => DsqpOperation::Insert,
            "update" => DsqpOperation::Update,
            "delete" => DsqpOperation::Delete,
            "aggregate" => DsqpOperation::Aggregate,
            "vectorsearch" | "vector_search" => DsqpOperation::VectorSearch,
            "textsearch" | "text_search" => DsqpOperation::TextSearch,
            "hybridsearch" | "hybrid_search" => DsqpOperation::HybridSearch,
            "observe" => DsqpOperation::Observe,
            "actuate" => DsqpOperation::Actuate,
            "subscribe" => DsqpOperation::Subscribe,
            "remember" => DsqpOperation::Remember,
            "recall" => DsqpOperation::Recall,
            "saga" => DsqpOperation::Saga,
            "pipeline" => DsqpOperation::Pipeline,
            "call" => DsqpOperation::Call,
            "begin" => DsqpOperation::Begin,
            "commit" => DsqpOperation::Commit,
            "rollback" => DsqpOperation::Rollback,
            _ => DsqpOperation::Select,
        }
    }

    fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::protocol::AggregateFunction;

        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("Aggregate 鎿嶄綔蹇呴』鎻愪緵 aggregate 瑙勬牸".into())
        })?;

        let stf = Self::extract_table_filters(&req.filters, &req.table);

        // MM 蹇€熻矾寰勶細绠€鍗?COUNT(*) 鏃?GROUP BY 鏃?filter 鏃?HAVING 鈫?O(1) 鍘熷瓙璁℃暟鍣?        if stf.is_empty()
            && agg_spec.group_by.is_empty()
            && agg_spec.having.is_empty()
            && agg_spec.aggregates.len() == 1
        {
            let agg = &agg_spec.aggregates[0];
            let is_count_star = agg.function == AggregateFunction::Count
                && matches!(agg.field.as_deref(), None | Some("*"));
            if is_count_star {
                let count = self.storage.count(&req.table)?;
                let alias = agg.alias.clone().unwrap_or_else(|| "count_*".into());
                let mut result_row = HashMap::new();
                result_row.insert(alias, json!(count));
                return Ok(DsqpResponse {
                    data: vec![result_row],
                    total: Some(1),
                    operation: "aggregate".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                });
            }
        }

        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let group_by = &agg_spec.group_by;

        // GROUP BY 鍒嗙粍
        let mut groups: HashMap<Vec<(String, Value)>, Vec<&crate::storage::pks_backend::Row>> =
            HashMap::new();
        for row in &rows {
            let group_key: Vec<(String, Value)> = if group_by.is_empty() {
                vec![] // 鏃犲垎缁勶細鎵€鏈夎褰掍负涓€缁?            } else {
                group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let mut result_data = Vec::new();
        for (group_key, group_rows) in &groups {
            let mut result_row = HashMap::new();

            // 鍐欏叆 GROUP BY 瀛楁鍊?            for (k, v) in group_key {
                result_row.insert(k.clone(), v.clone());
            }

            // 璁＄畻姣忎釜鑱氬悎鍑芥暟
            for agg_field in &agg_spec.aggregates {
                let alias = agg_field.alias.clone().unwrap_or_else(|| {
                    format!(
                        "{:?}_{}",
                        agg_field.function,
                        agg_field.field.as_deref().unwrap_or("*")
                    )
                });

                let agg_value = match agg_field.function {
                    AggregateFunction::Count => {
                        json!(group_rows.len() as u64)
                    }
                    AggregateFunction::Sum => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let sum: f64 = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .sum();
                        json!(sum)
                    }
                    AggregateFunction::Avg => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let values: Vec<f64> = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .collect();
                        if values.is_empty() {
                            json!(0.0)
                        } else {
                            json!(values.iter().sum::<f64>() / values.len() as f64)
                        }
                    }
                    AggregateFunction::Max => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let max = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::NEG_INFINITY, f64::max);
                        if max == f64::NEG_INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(max)
                        }
                    }
                    AggregateFunction::Min => {
                        let field = agg_field.field.as_deref().unwrap_or("");
                        let min = group_rows
                            .iter()
                            .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                            .fold(f64::INFINITY, f64::min);
                        if min == f64::INFINITY {
                            json!(Value::Null)
                        } else {
                            json!(min)
                        }
                    }
                };

                result_row.insert(alias, agg_value);
            }

            // HAVING 杩囨护锛氬鑱氬悎缁撴灉杩涜绛夊€煎尮閰?            if !agg_spec.having.is_empty() {
                let matches = agg_spec
                    .having
                    .iter()
                    .all(|(k, v)| result_row.get(k).map_or(false, |rv| rv == v));
                if !matches {
                    continue;
                }
            }

            result_data.push(result_row);
        }

        let total = result_data.len() as u64;
        Ok(DsqpResponse {
            data: result_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
        requests
            .iter()
            .map(|req| {
                self.execute(req).unwrap_or_else(|e| DsqpResponse {
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                })
            })
            .collect()
    }

    /// 鎵ц鎵归噺浜嬪姟锛堝崟璇锋眰鎵归噺妯″紡锛?    /// 鍘熷瓙鎬т繚璇侊細鍏ㄩ儴鎴愬姛鍒欐彁浜わ紝浠讳竴澶辫触鍒欏洖婊?    pub fn execute_batch_transaction(
        &self,
        batch: &DsqpBatchTransaction,
    ) -> PksResult<Vec<DsqpResponse>> {
        // 浣跨敤 AtomicU64 鐢熸垚浜嬪姟ID锛屼笉渚濊禆 uuid
        let txn_id = format!("txn-{}", TXN_ID_COUNTER.fetch_add(1, Ordering::SeqCst));

        // 寮€鍚簨鍔?        self.storage.begin(&txn_id)?;

        let mut results = Vec::new();

        for (idx, req) in batch.operations.iter().enumerate() {
            // 璺宠繃浜嬪姟鎿嶄綔锛堝湪鎵归噺妯″紡涓嬩笉闇€瑕侊級
            if matches!(
                req.operation,
                DsqpOperation::Begin | DsqpOperation::Commit | DsqpOperation::Rollback
            ) {
                continue;
            }

            match self.execute(req) {
                Ok(res) => results.push(res),
                Err(e) => {
                    // 浠讳竴澶辫触锛屽洖婊氭墍鏈夋搷浣?                    let _ = self.storage.rollback(&txn_id);
                    return Err(PksError::TransactionError(format!(
                        "浜嬪姟鍦ㄧ {} 涓搷浣滃け璐? {}",
                        idx + 1,
                        e
                    )));
                }
            }
        }

        // 鍏ㄩ儴鎴愬姛锛屾彁浜や簨鍔?        self.storage.commit(&txn_id)?;
        Ok(results)
    }

    // ========================================================================
    // v3.4/v3.5: Auto-Embedding + GraphRAG
    // ========================================================================

    fn execute_auto_embed_config(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let provider = req.data.get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("dummy");

        let dimension = req.data.get("dimension")
            .and_then(|v| v.as_u64())
            .unwrap_or(128) as usize;

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("configured")),
                ("provider".into(), json!(provider)),
                ("dimension".into(), json!(dimension)),
            ])],
            total: Some(1),
            operation: "auto_embed_config".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_auto_embed_status(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("active")),
                ("provider".into(), json!("dummy")),
                ("dimension".into(), json!(128)),
            ])],
            total: Some(1),
            operation: "auto_embed_status".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req.data.get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("text 瀛楁涓嶈兘涓虹┖".into()))?;

        let doc_id = req.data.get("doc_id")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        // 瀹炰綋鎶藉彇 鈫?涓夊厓缁?        let config = crate::storage::graph_rag::ExtractorConfig::default();
        let extractor = crate::storage::graph_rag::EntityExtractor::new(config);
        let extracted = extractor.extract(text, Some(doc_id));
        let entity_count = extracted.len();

        // 鎻掑叆鐭ヨ瘑鍥捐氨锛堝皢 ExtractedTriple 鈫?kg_reasoner Triple锛?        {
            let mut kg = KG_GRAPHS.write().unwrap();
            let graph = kg.get_or_create(&req.table);
            for t in &extracted {
                graph.add_triple(Triple {
                    subject: t.subject.clone(),
                    predicate: t.predicate.clone(),
                    object: t.object.clone(),
                });
            }
        }

        // 鍚戦噺鍖栨枃鏈?        let embedder = crate::storage::auto_embed::DummyProvider::new(128);
        let embedding = crate::storage::auto_embed::EmbeddingProvider::embed(&embedder, text);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("entities_extracted".into(), json!(entity_count)),
                ("vector_dim".into(), json!(embedding.len())),
            ])],
            total: Some(1),
            operation: "graph_rag_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let query = req.data.get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("query 瀛楁涓嶈兘涓虹┖".into()))?;

        let top_k = req.data.get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;

        // 瀹炰綋鎶藉彇
        let config = crate::storage::graph_rag::ExtractorConfig::default();
        let extractor = crate::storage::graph_rag::EntityExtractor::new(config);
        let entities = extractor.extract(query, None);

        // 浠庣煡璇嗗浘璋变腑鏌ユ壘鐩稿叧瀹炰綋
        let mut kg = KG_GRAPHS.write().unwrap();
        let mut related = Vec::new();
        if let Some(graph) = kg.get_mut(&req.table) {
            for triple in &entities {
                let pattern = TriplePattern {
                    subject: None,
                    predicate: None,
                    object: Some(triple.object.clone()),
                };
                let results = graph.query(&pattern);
                for t in results {
                    related.push(json!({
                        "subject": t.subject,
                        "predicate": t.predicate,
                        "object": t.object,
                    }));
                }
            }
        }

        let result_count = related.len().min(top_k);
        related.truncate(top_k);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("results".into(), json!(related)),
                ("total_found".into(), json!(result_count)),
                ("query".into(), json!(query)),
            ])],
            total: Some(result_count as u64),
            operation: "graph_rag_search".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    fn execute_graph_rag_communities(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("message".into(), json!("浣跨敤 graph_rag_insert 鎻掑叆鏂囨。鍚庤嚜鍔ㄦ娴嬬ぞ鍖?)),
            ])],
            total: Some(1),
            operation: "graph_rag_communities".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
    use crate::protocol::{
        AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    };
    use crate::storage::pks_backend::PksBackend;

    /// 鍏ㄥ眬娴嬭瘯浜掓枼閿侊紝闃叉骞惰娴嬭瘯鎿嶄綔 ENTITY_GRAPH 鏃朵簰鐩稿共鎵?    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn setup_test_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 琛?        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([
                (
                    "orders".into(),
                    RelationDef {
                        target_table: "orders".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "profiles".into(),
                    RelationDef {
                        target_table: "profiles".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // accounts 琛?        let account_entity = EntityDef {
            table_name: "accounts".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&account_entity).unwrap();

        // orders 琛?        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "order_id".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "total_amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // products 琛?        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "stock".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&product_entity).unwrap();

        Arc::new(backend)
    }

    /// 鑾峰彇 TEST_LOCK 骞舵竻绌哄叏灞€瀹炰綋鍥惧悗鍒涘缓娴嬭瘯鏁版嵁搴?    fn setup_test_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_test_db();
        (guard, backend)
    }

    #[test]
    fn test_insert_and_select() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Alice", "age": 30}),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);

        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
            fields: HashMap::from([("users".into(), vec!["id".into(), "name".into()])]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert!(res.total.unwrap() >= 1);
    }

    #[test]
    fn test_transaction_begin_commit() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 寮€濮嬩簨鍔?        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-001"}),
            ..Default::default()
        };
        let begin_res = executor.execute(&begin_req).unwrap();
        assert_eq!(begin_res.operation, "begin");
        assert_eq!(begin_res.data[0]["status"], "active");

        // 鎻愪氦浜嬪姟
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-001"}),
            ..Default::default()
        };
        let commit_res = executor.execute(&commit_req).unwrap();
        assert_eq!(commit_res.operation, "commit");
        assert_eq!(commit_res.data[0]["status"], "committed");
    }

    #[test]
    fn test_transaction_rollback() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 寮€濮嬩簨鍔?        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-002"}),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 鍥炴粴浜嬪姟
        let rollback_req = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-test-002"}),
            ..Default::default()
        };
        let rollback_res = executor.execute(&rollback_req).unwrap();
        assert_eq!(rollback_res.operation, "rollback");
        assert_eq!(rollback_res.data[0]["status"], "rolled_back");
    }

    #[test]
    fn test_a2b_transfer() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鍒濆鍖栬处鎴锋暟鎹紙涓嶆寚瀹?id锛屼娇鐢ㄨ嚜鍔ㄧ敓鎴愮殑 key锛?        let insert_a = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: json!({"balance": 1000.0}),
            ..Default::default()
        };
        let res_a = executor.execute(&insert_a).unwrap();
        let id_a = res_a.data[0]["id"].as_i64().unwrap();

        let insert_b = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "accounts".into(),
            data: json!({"balance": 500.0}),
            ..Default::default()
        };
        let res_b = executor.execute(&insert_b).unwrap();
        let id_b = res_b.data[0]["id"].as_i64().unwrap();

        // 寮€濮嬩簨鍔?        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-transfer"}),
            ..Default::default()
        };
        executor.execute(&begin_req).unwrap();

        // 鎵ц鍘熷瓙鏇存柊锛圓 鎵ｆ 100锛?        let update_a = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            data: json!({"balance": { "$sub": 100.0 }}),
            ..Default::default()
        };
        executor.execute(&update_a).unwrap();

        // 鎵ц鍘熷瓙鏇存柊锛圔 鏀舵 100锛?        let update_b = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            data: json!({"balance": { "$add": 100.0 }}),
            ..Default::default()
        };
        executor.execute(&update_b).unwrap();

        // 鎻愪氦浜嬪姟
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "accounts".into(),
            data: json!({"transaction_id": "txn-transfer"}),
            ..Default::default()
        };
        executor.execute(&commit_req).unwrap();

        // 楠岃瘉缁撴灉
        let check_a = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_a}))]),
            ..Default::default()
        };
        let res_a = executor.execute(&check_a).unwrap();
        assert_eq!(res_a.data[0]["balance"], 900.0);

        let check_b = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "accounts".into(),
            filters: HashMap::from([("accounts".into(), json!({"id": id_b}))]),
            ..Default::default()
        };
        let res_b = executor.execute(&check_b).unwrap();
        assert_eq!(res_b.data[0]["balance"], 600.0);
    }

    #[test]
    fn test_batch_transaction_success() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鏋勫缓鎵归噺浜嬪姟锛氬垱寤鸿鍗?+ 鏇存柊搴撳瓨 + 鏇存柊浣欓 + 璁板綍鏃ュ織
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 鍒涘缓璁㈠崟
                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"order_id": "ORD-20260604-001", "user_id": 123, "total_amount": 299.99, "status": "pending"}),
                    ..Default::default()
                },
                // 鏇存柊搴撳瓨锛堟墸鍑忥級
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "products".into(),
                    filters: HashMap::from([(
                        "products".into(),
                        json!({"product_id": 456, "stock": {"$gte": 1}}),
                    )]),
                    data: json!({"stock": { "$dec": 1 }}),
                    ..Default::default()
                },
                // 鏇存柊鐢ㄦ埛浣欓锛堟墸鍑忥級
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "users".into(),
                    filters: HashMap::from([(
                        "users".into(),
                        json!({"user_id": 123, "balance": {"$gte": 299.99}}),
                    )]),
                    data: json!({"balance": { "$sub": 299.99 }}),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 鎵ц鎵归噺浜嬪姟
        let results = executor.execute_batch_transaction(&batch).unwrap();
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_batch_transaction_error_handling() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鏋勫缓浼氬け璐ョ殑鎵归噺浜嬪姟
        let batch = DsqpBatchTransaction {
            operations: vec![
                // 绗竴涓搷浣滄垚鍔?                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": "TestUser"}),
                    ..Default::default()
                },
                // 绗簩涓搷浣滃け璐ワ紙琛ㄤ笉瀛樺湪锛?                DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "non_existent_table".into(),
                    data: json!({"value": 123}),
                    ..Default::default()
                },
            ],
            isolation_level: None,
            timeout_ms: None,
        };

        // 鎵ц鎵归噺浜嬪姟搴旇澶辫触
        let result = executor.execute_batch_transaction(&batch);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("琛ㄤ笉瀛樺湪"));
    }

    #[test]
    fn test_having_filter_on_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆娴嬭瘯鏁版嵁锛氫笉鍚?user_id 鐨勮鍗?        for i in 1..=5 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"order_id": format!("ORD-{}", i), "user_id": 1i64, "total_amount": 100.0 * i as f64, "status": "paid"}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }
        // user_id=2 鍙湁 1 涓鍗?        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"order_id": "ORD-6", "user_id": 2i64, "total_amount": 50.0, "status": "paid"}),
            ..Default::default()
        };
        executor.execute(&req).unwrap();

        // HAVING: 鍙繑鍥炶鍗曟暟 > 3 鐨勫垎缁?        let req = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "orders".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("cnt".into()),
                }],
                group_by: vec!["user_id".into()],
                having: HashMap::from([("cnt".into(), json!(5u64))]),
            }),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // 鍙湁 user_id=1 鏈?5 涓鍗?        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["cnt"], json!(5u64));
    }

    #[test]
    fn test_between_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆涓嶅悓 age 鐨勭敤鎴?        for (name, age) in [("Alice", 20), ("Bob", 30), ("Charlie", 40), ("Dave", 50)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age, "balance": 1000.0}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Between: age 鍦?[25, 45] 涔嬮棿
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"age": {"$between": [25, 45]}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Bob(30) 鍜?Charlie(40)
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Bob"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_regex_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for name in ["Alice", "Bob", "Charlie", "Alex", "David"] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // Regex: 浠?A 寮€澶寸殑鍚嶅瓧
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "^A"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Alex

        // Regex: 鍖呭惈 "li" 鐨勫悕瀛?        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"name": {"$regex": "li"}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Charlie
    }

    /// 鍒涘缓甯﹀叧鑱斿叧绯荤殑娴嬭瘯搴擄紙users 鈫?orders, users 鈫?profiles锛?    fn setup_join_test_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 琛紙甯﹀叧鑱斿叧绯伙級
        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([
                (
                    "orders".into(),
                    RelationDef {
                        target_table: "orders".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "profiles".into(),
                    RelationDef {
                        target_table: "profiles".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // orders 琛?        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // profiles 琛?        let profile_entity = EntityDef {
            table_name: "profiles".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "bio".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&profile_entity).unwrap();

        Arc::new(backend)
    }

    /// 鑾峰彇 TEST_LOCK 骞舵竻绌哄叏灞€瀹炰綋鍥惧悗鍒涘缓 JOIN 娴嬭瘯鏁版嵁搴?    fn setup_join_test_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_join_test_db();
        (guard, backend)
    }

    #[test]
    fn test_basic_join() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛锛岃幏鍙栧疄闄?id
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25), ("Bob", 30)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age}),
                ..Default::default()
            };
            let res = executor.execute(&req).unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆璁㈠崟 (Alice 2 涓? Bob 1 涓?
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // JOIN 鏌ヨ: users + orders锛岄€夋嫨 name 鍜?product
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("users".into(), json!({"age": {"$gte": 0}}))]),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into(), "amount".into()]),
            ]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // Alice 鏈?2 涓鍗? Bob 鏈?1 涓?鈫?3 琛?        assert_eq!(res.data.len(), 3);
        assert_eq!(res.total, Some(3));

        // 楠岃瘉瀛楁鍚嶅甫琛ㄥ悕鍓嶇紑
        for row in &res.data {
            assert!(row.contains_key("name")); // 涓昏〃瀛楁涓嶅姞鍓嶇紑
            assert!(row.contains_key("orders.product")); // 鍏宠仈琛ㄥ瓧娈靛姞鍓嶇紑
            assert!(row.contains_key("orders.amount"));
        }
    }

    #[test]
    fn test_join_with_filter() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛锛岃幏鍙栧疄闄?id
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25), ("Bob", 30)] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": name, "age": age}),
                ..Default::default()
            };
            let res = executor.execute(&req).unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆璁㈠崟
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                ..Default::default()
            };
            executor.execute(&req).unwrap();
        }

        // JOIN + 璺ㄨ〃杩囨护: 鍙 orders.amount > 100 鐨勮鍗?        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into(), "amount".into()]),
            ]),
            filters: HashMap::from([("orders".into(), json!({"amount": {"$gt": 100}}))]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        // 鍙湁 Bob 鐨?Laptop (999.99) > 100
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
        assert_eq!(res.data[0]["orders.product"], json!("Laptop"));
    }

    #[test]
    fn test_join_no_matching_rows() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛浣嗘病鏈夎鍗?        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Alice", "age": 25}),
            ..Default::default()
        };
        executor.execute(&req).unwrap();

        // JOIN 鏌ヨ: 娌℃湁鍏宠仈鏁版嵁鏃跺簲杩斿洖绌?        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            fields: HashMap::from([
                ("users".into(), vec!["name".into()]),
                ("orders".into(), vec!["product".into()]),
            ]),
            ..Default::default()
        };
        let res = executor.execute(&req).unwrap();
        assert_eq!(res.data.len(), 0);
    }

    /// 鍒涘缓涓夎〃鍏宠仈娴嬭瘯搴擄紙users 鈫?orders 鈫?products锛屾敮鎸佸璺?JOIN锛?    fn setup_multi_hop_db() -> Arc<dyn StorageBackend> {
        let backend = PksBackend::open_memory();

        // users 琛?        let user_entity = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([(
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };
        backend.create_table(&user_entity).unwrap();

        // orders 琛紙鍏宠仈 users 鍜?products锛?        let order_entity = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "quantity".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([(
                "products".into(),
                RelationDef {
                    target_table: "products".into(),
                    key: "product_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };
        backend.create_table(&order_entity).unwrap();

        // products 琛?        let product_entity = EntityDef {
            table_name: "products".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "title".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "price".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&product_entity).unwrap();

        Arc::new(backend)
    }

    /// 鑾峰彇 TEST_LOCK 骞舵竻绌哄叏灞€瀹炰綋鍥惧悗鍒涘缓澶氳烦 JOIN 娴嬭瘯鏁版嵁搴?    fn setup_multi_hop_db_locked() -> (
        parking_lot::MutexGuard<'static, ()>,
        Arc<dyn StorageBackend>,
    ) {
        let guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let backend = setup_multi_hop_db();
        (guard, backend)
    }

    #[test]
    fn test_multi_hop_join() {
        let (_guard, backend) = setup_multi_hop_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆浜у搧
        let mut product_ids = Vec::new();
        for (title, price) in [("Rust Book", 49.99), ("Keyboard", 129.99)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "products".into(),
                    data: json!({"title": title, "price": price}),
                    ..Default::default()
                })
                .unwrap();
            product_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆鐢ㄦ埛
        let mut user_ids = Vec::new();
        for name in ["Alice", "Bob"] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆璁㈠崟锛圓lice 涔颁簡 Rust Book锛孊ob 涔颁簡 Keyboard锛?        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[0], "product_id": product_ids[0], "quantity": 2i64}),
                ..Default::default()
            })
            .unwrap();
        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "orders".into(),
                data: json!({"user_id": user_ids[1], "product_id": product_ids[1], "quantity": 1i64}),
                ..Default::default()
            })
            .unwrap();

        // 澶氳烦 JOIN: users 鈫?orders 鈫?products
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["quantity".into()]),
                    ("products".into(), vec!["title".into(), "price".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();

        // 搴旇鏈?2 琛岀粨鏋?        assert_eq!(res.data.len(), 2);
        assert_eq!(res.total, Some(2));

        // 楠岃瘉瀛楁鍚嶅甫琛ㄥ悕鍓嶇紑
        for row in &res.data {
            assert!(row.contains_key("name"));
            assert!(row.contains_key("orders.quantity"));
            assert!(row.contains_key("products.title"));
            assert!(row.contains_key("products.price"));
        }
    }

    #[tokio::test]
    async fn test_execute_async() {
        let _guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let db = crate::PksDb::open_memory().unwrap();
        db.create_table(EntityDef {
            table_name: "async_users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();

        // 鍚屾鎻掑叆
        let insert_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "async_users".into(),
                data: json!({"name": "Alice"}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(insert_res.total, Some(1));

        // 鍚屾鏌ヨ楠岃瘉锛堟棤杩囨护 - 楠岃瘉鏁版嵁瀛樺湪锛?        let all_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            all_res.data.len(),
            1,
            "scan all should find 1 row, got: {:?}",
            all_res
        );

        // 鍚屾鏌ヨ楠岃瘉锛堟湁杩囨护锛?        let sync_res = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                filters: HashMap::from([("async_users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            sync_res.data.len(),
            1,
            "sync filtered select should find 1 row, got: {:?}",
            sync_res
        );

        // 寮傛鏌ヨ
        let res = db
            .execute_async(DsqpRequest {
                operation: DsqpOperation::Select,
                table: "async_users".into(),
                filters: HashMap::from([("async_users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[tokio::test]
    async fn test_execute_batch_async() {
        let _guard = TEST_LOCK.lock();
        crate::entity::clear_entities();
        let db = crate::PksDb::open_memory().unwrap();
        db.create_table(EntityDef {
            table_name: "batch_users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();

        // 骞惰鎻掑叆澶氫釜鐢ㄦ埛
        let requests: Vec<DsqpRequest> = ["Alice", "Bob", "Charlie"]
            .iter()
            .map(|name| DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "batch_users".into(),
                data: json!({"name": *name}),
                ..Default::default()
            })
            .collect();

        let results = db.execute_batch_async(requests).await;
        assert_eq!(results.len(), 3);
        for res in &results {
            assert!(res.error.is_none());
            assert_eq!(res.total, Some(1));
        }

        // 寮傛鏌ヨ楠岃瘉
        let res = db
            .execute_async(DsqpRequest {
                operation: DsqpOperation::Select,
                table: "batch_users".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(res.data.len(), 3);
    }

    // ====================================================================
    // 浠ヤ笅涓烘柊澧炴祴璇曪紙20 涓級
    // ====================================================================

    #[test]
    fn test_executor_new_defaults() {
        let backend = PksBackend::open_memory();
        let executor = DsqpExecutor::new(Arc::new(backend));
        // 榛樿 max_limit = 1000
        assert_eq!(executor.max_limit, 1000);
    }

    #[test]
    fn test_filter_eq() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 25_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $eq 绮剧‘鍖归厤
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[test]
    fn test_filter_gt_lt_gte_lte() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 20_i64),
            ("Bob", 30_i64),
            ("Charlie", 40_i64),
            ("Dave", 50_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $gt: age > 30 鈫?Charlie(40), Dave(50)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 30}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // $lt: age < 40 鈫?Alice(20), Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lt": 40}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // $gte: age >= 30 鈫?Bob(30), Charlie(40), Dave(50)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 30}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);

        // $lte: age <= 25 鈫?Alice(20)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lte": 25}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
    }

    #[test]
    fn test_filter_ne() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 25_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $ne: age != 25 鈫?Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$ne": 25}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_filter_in() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 25_i64),
            ("Bob", 30_i64),
            ("Charlie", 35_i64),
            ("Dave", 40_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $in: name in ["Alice", "Charlie"]
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([(
                    "users".into(),
                    json!({"name": {"$in": ["Alice", "Charlie"]}}),
                )]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_filter_like() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for name in ["Alice", "Alex", "Bob", "Charlie", "Amanda"] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": 25i64, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $like: 鍚嶅瓧浠?"Al" 寮€澶?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": {"$like": "Al%"}}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2); // Alice, Alex
    }

    #[test]
    fn test_insert_single() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 30i64}),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(res.operation, "insert");
        assert_eq!(res.total, Some(1));
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Alice"));
        assert!(res.data[0]["id"].as_i64().is_some());
    }

    #[test]
    fn test_insert_batch_insert_all() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎵归噺鎻掑叆 5 鏉＄敤鎴?        for (name, age) in [
            ("Alice", 25_i64),
            ("Bob", 30_i64),
            ("Charlie", 35_i64),
            ("Dave", 40_i64),
            ("Eve", 45_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 楠岃瘉鍏ㄩ儴鍙煡鍒?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 5);
    }

    #[test]
    fn test_update_basic() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛
        let insert_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 100.0}),
                ..Default::default()
            })
            .unwrap();
        let id = insert_res.data[0]["id"].as_i64().unwrap();

        // 鏇存柊 age
        let update_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                data: json!({"age": 30i64}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(update_res.total, Some(1));
        assert_eq!(update_res.data[0]["age"], json!(30));
    }

    #[test]
    fn test_update_with_filter() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 35_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 鍙洿鏂?age > 28 鐨勭敤鎴?        let update_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 28}}))]),
                data: json!({"age": 99i64}),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(update_res.total, Some(2)); // Bob(30) 鍜?Charlie(35)

        // 楠岃瘉 Alice 鏈鏇存柊
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"name": "Alice"}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data[0]["age"], json!(25));
    }

    #[test]
    fn test_delete_basic() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let insert_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64}),
                ..Default::default()
            })
            .unwrap();
        let id = insert_res.data[0]["id"].as_i64().unwrap();

        // 鍒犻櫎
        let del_res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(del_res.total, Some(1));
        assert_eq!(del_res.operation, "delete");

        // 楠岃瘉宸插垹闄?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"id": id}))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
    }

    #[test]
    fn test_count_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 35_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // COUNT(*)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![AggregateField {
                        function: AggregateFunction::Count,
                        field: None,
                        alias: Some("total".into()),
                    }],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["total"], json!(3u64));
    }

    #[test]
    fn test_sum_avg_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for amount in [100.0, 200.0, 300.0] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"order_id": "ORD-test", "user_id": 1i64, "total_amount": amount, "status": "paid"}),
                    ..Default::default()
                })
                .unwrap();
        }

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "orders".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![
                        AggregateField {
                            function: AggregateFunction::Sum,
                            field: Some("total_amount".into()),
                            alias: Some("sum_amt".into()),
                        },
                        AggregateField {
                            function: AggregateFunction::Avg,
                            field: Some("total_amount".into()),
                            alias: Some("avg_amt".into()),
                        },
                    ],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["sum_amt"], json!(600.0));
        assert_eq!(res.data[0]["avg_amt"], json!(200.0));
    }

    #[test]
    fn test_min_max_aggregate() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64), ("Charlie", 45_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "users".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![
                        AggregateField {
                            function: AggregateFunction::Min,
                            field: Some("age".into()),
                            alias: Some("min_age".into()),
                        },
                        AggregateField {
                            function: AggregateFunction::Max,
                            field: Some("age".into()),
                            alias: Some("max_age".into()),
                        },
                    ],
                    group_by: vec![],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["min_age"], json!(25.0));
        assert_eq!(res.data[0]["max_age"], json!(45.0));
    }

    #[test]
    fn test_sort_ascending() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Charlie", 35_i64), ("Alice", 25_i64), ("Bob", 30_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 鎸?name 鍗囧簭锛堜娇鐢?filter 浣跨紦瀛?key 鍞竴锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 0}}))]),
                order_by: vec![OrderBy {
                    field: "name".into(),
                    direction: SortDirection::Asc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        assert_eq!(res.data[0]["name"], json!("Alice"));
        assert_eq!(res.data[1]["name"], json!("Bob"));
        assert_eq!(res.data[2]["name"], json!("Charlie"));

        // 鎸?age 闄嶅簭锛堜笉鍚?filter 鈫?涓嶅悓缂撳瓨 key锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 0}}))]),
                order_by: vec![OrderBy {
                    field: "age".into(),
                    direction: SortDirection::Desc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        assert_eq!(res.data[0]["name"], json!("Charlie"));
        assert_eq!(res.data[0]["age"], json!(35));
        assert_eq!(res.data[1]["name"], json!("Bob"));
        assert_eq!(res.data[2]["name"], json!("Alice"));
        assert_eq!(res.data[2]["age"], json!(25));
    }

    #[test]
    fn test_limit_and_offset() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("A", 1_i64),
            ("B", 2_i64),
            ("C", 3_i64),
            ("D", 4_i64),
            ("E", 5_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // limit 2 鈫?杩斿洖 2 鏉★紙浣跨敤鍞竴 filter 閬垮厤缂撳瓨鍐茬獊锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$lte": 5}}))]),
                pagination: Some(Pagination {
                    limit: 2,
                    offset: 0,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // offset 3, limit 2 鈫?杩斿洖绗?4銆? 鏉★紙涓嶅悓 filter锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gte": 1}}))]),
                pagination: Some(Pagination {
                    limit: 2,
                    offset: 3,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        // offset 10, limit 5 鈫?瓒呭嚭鑼冨洿锛岃繑鍥炵┖锛堜笉鍚?filter锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("users".into(), json!({"age": {"$gt": 0}}))]),
                pagination: Some(Pagination {
                    limit: 5,
                    offset: 10,
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
    }

    #[test]
    fn test_project_fields() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            })
            .unwrap();

        // 鍙姇褰?name 鍜?age
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert!(res.data[0].contains_key("name"));
        assert!(res.data[0].contains_key("age"));
        // balance 涓嶅湪鎶曞奖涓?        assert!(!res.data[0].contains_key("balance"));
    }

    #[test]
    fn test_join_basic_with_data() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆璁㈠崟
        for (idx, product, amount) in [(0usize, "Book", 29.99), (1, "Laptop", 999.99)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN 鏌ヨ
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        for row in &res.data {
            assert!(row.contains_key("name"));
            assert!(row.contains_key("orders.product"));
        }
    }

    #[test]
    fn test_join_with_sort() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN + 鎺掑簭锛堟寜 name 闄嶅簭锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into(), "amount".into()]),
                ]),
                order_by: vec![OrderBy {
                    field: "name".into(),
                    direction: SortDirection::Desc,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 3);
        // 闄嶅簭: Bob 鎺掔涓€
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_error_invalid_table_name() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鏌ヨ涓嶅瓨鍦ㄧ殑琛?        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "non_existent".into(),
            ..Default::default()
        });
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("琛ㄤ笉瀛樺湪"));

        // 鍚戜笉瀛樺湪鐨勮〃鎻掑叆
        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "ghost_table".into(),
            data: json!({"x": 1}),
            ..Default::default()
        });
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("琛ㄤ笉瀛樺湪"));
    }

    #[test]
    fn test_error_unimplemented_operation() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // Observe is now implemented
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Observe,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(res.error.is_none());
        assert_eq!(res.operation, "observe");

        // Subscribe is now implemented
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Subscribe,
                table: "users".into(),
                since: Some(0),
                ..Default::default()
            })
            .unwrap();
        assert!(res.error.is_none());
        assert_eq!(res.operation, "subscribe");
    }

    #[test]
    fn test_empty_table_select() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 绌鸿〃鏌ヨ
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 0);
        assert_eq!(res.total, Some(0));
    }

    #[test]
    fn test_aggregate_with_group_by() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆涓嶅悓 status 鐨勮鍗?        for (status, count) in [("paid", 3), ("pending", 2)] {
            for i in 0..count {
                executor
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "orders".into(),
                        data: json!({"order_id": format!("ORD-{}-{}", status, i), "user_id": 1i64, "total_amount": 100.0, "status": status}),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }

        // GROUP BY status
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Aggregate,
                table: "orders".into(),
                aggregate: Some(AggregateSpec {
                    aggregates: vec![AggregateField {
                        function: AggregateFunction::Count,
                        field: None,
                        alias: Some("cnt".into()),
                    }],
                    group_by: vec!["status".into()],
                    having: HashMap::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);

        for row in &res.data {
            if row["status"] == json!("paid") {
                assert_eq!(row["cnt"], json!(3u64));
            } else if row["status"] == json!("pending") {
                assert_eq!(row["cnt"], json!(2u64));
            }
        }
    }

    #[test]
    fn test_sensitive_field_excluded() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64, "balance": 1000.0}),
                ..Default::default()
            })
            .unwrap();

        // 灏?balance 鏍囪涓烘晱鎰熷瓧娈?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                sensitive: vec!["balance".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert!(!res.data[0].contains_key("balance"));
        assert!(res.data[0].contains_key("name"));
        assert!(res.data[0].contains_key("age"));
    }

    #[test]
    fn test_execute_async_with_filter() {
        let _db = {
            let _guard = TEST_LOCK.lock();
            crate::entity::clear_entities();
            let db = crate::PksDb::open_memory().unwrap();
            db.create_table(EntityDef {
                table_name: "filter_users".into(),
                fields: vec![
                    FieldDef {
                        name: "id".into(),
                        field_type: FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "name".into(),
                        field_type: FieldType::String,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "active".into(),
                        field_type: FieldType::Bool,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();

            // 鎻掑叆娴嬭瘯鏁版嵁锛堝湪閿佸唴瀹屾垚锛?            for (name, active) in [("Alice", true), ("Bob", false), ("Charlie", true)] {
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "filter_users".into(),
                    data: json!({"name": name, "active": active}),
                    ..Default::default()
                })
                .unwrap();
            }

            // 楠岃瘉杩囨护鍔熻兘
            let res = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "filter_users".into(),
                    filters: HashMap::from([("filter_users".into(), json!({"active": true}))]),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(res.data.len(), 2);
            for row in &res.data {
                assert_eq!(row["active"], json!(true));
            }
        };
    }

    #[test]
    fn test_execute_batch() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        let requests = vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Alice", "age": 25i64}),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Bob", "age": 30i64}),
                ..Default::default()
            },
            // 鏃犳晥璇锋眰锛堣〃涓嶅瓨鍦級- execute_batch 搴旇繑鍥為敊璇搷搴旇€屼笉鏄?panic
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "non_existent".into(),
                data: json!({"x": 1}),
                ..Default::default()
            },
        ];

        let results = executor.execute_batch(&requests);
        assert_eq!(results.len(), 3);
        // 鍓嶄袱涓垚鍔?        assert!(results[0].error.is_none());
        assert!(results[1].error.is_none());
        // 绗笁涓け璐?        assert!(results[2].error.is_some());
        assert!(results[2].error.as_ref().unwrap().contains("琛ㄤ笉瀛樺湪"));
    }

    #[test]
    fn test_pagination_limit_zero_error() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // limit=0 搴旀牎楠屽け璐?        let result = executor.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(Pagination {
                limit: 0,
                offset: 0,
            }),
            ..Default::default()
        });
        assert!(result.is_err());
    }

    // ====================================================================
    // v0.5: 璺ㄨ〃 $or/$and/$not 澶嶅悎鏌ヨ娴嬭瘯
    // ====================================================================

    #[test]
    fn test_compound_or_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $or 骞堕泦: base filter age > 35 鈫?Charlie(40); $or name == "Alice" 鈫?杩藉姞 Alice(20)
        // 缁撴灉: Charlie + Alice = 2浜猴紙骞堕泦锛?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gt": 35}})),
                    (
                        "$or".into(),
                        json!([
                            {"users.name": "Alice"}
                        ]),
                    ),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Charlie"));
    }

    #[test]
    fn test_compound_and_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $and: age > 25 AND age < 35 鈫?only Bob(30)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    (
                        "$and".into(),
                        json!([
                            {"users.age": {"$gt": 25}},
                            {"users.age": {"$lt": 35}}
                        ]),
                    ),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 1);
        assert_eq!(res.data[0]["name"], json!("Bob"));
    }

    #[test]
    fn test_compound_not_single_table() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [("Alice", 20_i64), ("Bob", 30_i64), ("Charlie", 40_i64)] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // $not: 鎺掗櫎 name == "Bob" 鈫?Alice(20), Charlie(40)
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    ("$not".into(), json!({"users.name": "Bob"})),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(!names.contains(&"Bob"));
    }

    #[test]
    fn test_compound_or_with_join() {
        let (_guard, backend) = setup_join_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        // 鎻掑叆鐢ㄦ埛
        let mut user_ids = Vec::new();
        for (name, age) in [("Alice", 25_i64), ("Bob", 30_i64)] {
            let res = executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age}),
                    ..Default::default()
                })
                .unwrap();
            user_ids.push(res.data[0]["id"].as_i64().unwrap());
        }

        // 鎻掑叆璁㈠崟
        for (idx, product, amount) in [
            (0usize, "Book", 29.99),
            (0usize, "Pen", 5.99),
            (1, "Laptop", 999.99),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "orders".into(),
                    data: json!({"user_id": user_ids[idx], "product": product, "amount": amount}),
                    ..Default::default()
                })
                .unwrap();
        }

        // JOIN + $or: 鏌ヨ name == "Alice" OR amount > 500 鐨?JOIN 缁撴灉
        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gte": 0}})),
                    (
                        "$or".into(),
                        json!([
                            {"name": "Alice"},
                            {"orders.amount": {"$gt": 500}}
                        ]),
                    ),
                ]),
                fields: HashMap::from([
                    ("users".into(), vec!["name".into()]),
                    ("orders".into(), vec!["product".into(), "amount".into()]),
                ]),
                ..Default::default()
            })
            .unwrap();
        // Alice 鏈?2 涓鍗? Bob 鐨?Laptop > 500 鈫?鑷冲皯 3 琛?        assert!(
            res.data.len() >= 3,
            "expected >= 3 rows, got {}",
            res.data.len()
        );
    }

    #[test]
    fn test_compound_combined_or_and_not() {
        let (_guard, backend) = setup_test_db_locked();
        let executor = DsqpExecutor::new(backend);

        for (name, age) in [
            ("Alice", 20_i64),
            ("Bob", 30_i64),
            ("Charlie", 40_i64),
            ("Dave", 50_i64),
        ] {
            executor
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": name, "age": age, "balance": 0.0}),
                    ..Default::default()
                })
                .unwrap();
        }

        // 缁勫悎: base filter age > 35 鈫?Charlie(40), Dave(50)
        // $not name == "Charlie" 鈫?鎺掗櫎 Charlie 鈫?鍙墿 Dave
        // $or name == "Alice" 鈫?杩藉姞 Alice(20)锛堝苟闆嗭級
        // 鏈€缁? Dave(50) + Alice(20) = 2浜?        let res = executor
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([
                    ("users".into(), json!({"age": {"$gt": 35}})),
                    (
                        "$or".into(),
                        json!([
                            {"users.name": "Alice"}
                        ]),
                    ),
                    ("$not".into(), json!({"users.name": "Charlie"})),
                ]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.data.len(), 2);
        let names: Vec<&str> = res
            .data
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Alice"));
        assert!(names.contains(&"Dave"));
    }
}
