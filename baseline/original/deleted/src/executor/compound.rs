/// 澶嶅悎鏌ヨ妯″潡 - 璐熻矗澶勭悊 $or, $and, $not 澶嶅悎鏌ヨ鏉′欢
///
/// 鑱岃矗锛?/// 1. 瑙ｆ瀽澶嶅悎鏌ヨ鏉′欢锛屽垎绂诲崟琛ㄨ繃婊ゅ拰澶嶅悎鏉′欢
/// 2. 妫€娴嬫槸鍚︽秹鍙婂琛?JOIN
/// 3. 鍗曡〃锛氱洿鎺ュ湪 Row 涓婂仛闆嗗悎杩愮畻锛坮etain/extend锛?/// 4. 澶氳〃锛氬厛鎵ц JOIN锛屽啀鍦?JOIN 缁撴灉涓婂簲鐢ㄥ鍚堣繃婊?///
/// 璁捐鎬濇兂锛?/// - OR: 骞堕泦 (鈭?
/// - AND: 浜ら泦 (鈭?
/// - NOT: 琛ラ泦 (卢)

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{FilterOp, SortDirection};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 鎵ц澶嶅悎鏌ヨ鍏ュ彛锛?or/$and/$not锛?    pub fn execute_compound_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 鍒嗙鍗曡〃杩囨护鍜屽鍚堟潯浠?        let mut table_filters: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut compound_or: Option<&Value> = None;
        let mut compound_and: Option<&Value> = None;
        let mut compound_not: Option<&Value> = None;
        let mut compound_nor: Option<&Value> = None;

        for (key, val) in &req.filters {
            match key.as_str() {
                "$or" => compound_or = Some(val),
                "$and" => compound_and = Some(val),
                "$not" => compound_not = Some(val),
                "$nor" => compound_nor = Some(val),
                _ => {
                    if let Value::Object(map) = val {
                        let filters: HashMap<String, Value> =
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        table_filters.insert(key.clone(), filters);
                    }
                }
            }
        }

        // 2. 鏀堕泦鎵€鏈夋秹鍙婄殑琛?        let mut all_tables: HashSet<String> =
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
            return self.execute_compound_query_with_join(
                req,
                &table_filters,
                compound_or,
                compound_and,
                compound_not,
                compound_nor,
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
            compound_nor,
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
        compound_nor: Option<&Value>,
    ) -> PksResult<DsqpResponse> {
        let stf = table_filters.get(&req.table).cloned().unwrap_or_default();

        // 鎵弿涓昏〃
        let mut rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        // $not: 鎺掗櫎婊¤冻鏉′欢鐨勮
        if let Some(not_val) = compound_not {
            let not_conditions = Self::parse_compound_conditions(not_val, &req.table);
            rows.retain(|row| !Self::row_matches_conditions(row, &not_conditions));
        }

        // $nor: 鎺掗櫎婊¤冻浠讳竴鏉′欢缁勭殑琛岋紙NOR = NOT OR锛?        if let Some(nor_val) = compound_nor {
            if let Some(items) = nor_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, &req.table);
                    rows.retain(|row| !Self::row_matches_conditions(row, &conditions));
                }
            }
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
                let existing_keys: HashSet<i64> = rows.iter().map(|r| r.key).collect();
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
        compound_nor: Option<&Value>,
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
            pagination: None,
            order_by: vec![],
            sensitive: vec![],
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
            backup_path: None,
            vector_field: None,
            join_type: None,
        };

        let mut response = self.execute_select_joined(&join_req, join_tables)?;

        // 鍦?JOIN 缁撴灉涓婂簲鐢ㄥ鍚堣繃婊?        if let Some(not_val) = compound_not {
            let conditions = Self::parse_compound_conditions_from_value(not_val);
            response
                .data
                .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
        }

        // $nor: 鎺掗櫎婊¤冻浠讳竴鏉′欢缁勭殑琛?        if let Some(nor_val) = compound_nor {
            if let Some(items) = nor_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions_from_value(item);
                    response
                        .data
                        .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
                }
            }
        }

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

        if let Some(or_val) = compound_or {
            if let Some(items) = or_val.as_array() {
                let existing_fps: HashSet<String> = response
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
    fn parse_compound_conditions(
        value: &Value,
        table: &str,
    ) -> Vec<(String, FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                let field_name = if key.contains('.') {
                    let parts: Vec<&str> = key.splitn(2, '.').collect();
                    if parts[0] == table {
                        parts[1].to_string()
                    } else {
                        continue;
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
    fn parse_compound_conditions_from_value(value: &Value) -> Vec<(String, FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                let field_name = key.clone();
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 妫€鏌?Row 鏄惁鍖归厤鏉′欢鍒楄〃锛圓ND 璇箟锛氬叏閮ㄦ弧瓒筹級
    fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 妫€鏌?HashMap<String, Value> 琛屾槸鍚﹀尮閰嶆潯浠跺垪琛紙AND 璇箟锛?    fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 閫氱敤 FilterOp 鍖归厤
    fn value_matches_filter_op(val: &Value, op: &FilterOp) -> bool {
        match op {
            FilterOp::Eq(expected) => val == expected,
            FilterOp::Ne(expected) => val != expected,
            FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
            FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
            FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
            FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
            FilterOp::In(values) => values.contains(val),
            FilterOp::Nin(values) => !values.contains(val),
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
                if *is_null { val.is_null() } else { !val.is_null() }
            }
            FilterOp::Exists(exists) => {
                if *exists { !val.is_null() } else { val.is_null() }
            }
            FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
            FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
            _ => true,
        }
    }
}
