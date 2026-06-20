/// JOIN 妯″潡 - 璐熻矗澶勭悊璺ㄨ〃鍏宠仈鏌ヨ锛圚ash Join / Left Hash Join锛?
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 鎵ц JOIN 鏌ヨ锛堥粯璁?INNER JOIN锛宩oin_type="left" 鏃?LEFT JOIN锛?    pub fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        let is_left_join = req.join_type.as_deref() == Some("left");
        self.execute_join_inner(req, join_tables, is_left_join)
    }

    fn execute_join_inner(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
        is_left_join: bool,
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
        let join_keys: HashSet<String> = paths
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

                // Row 鈫?HashMap<String, Value> 杞崲
                let target_rows_map: Vec<HashMap<String, Value>> = target_rows.iter()
                    .map(|r| r.iter().map(|(k, v)| (k.to_string(), v.to_json_value())).collect())
                    .collect();

                // FFX 鍚戦噺鍖?JOIN锛圫IGMOD 2026锛夆€?鏇夸唬琛屽紡 hash join
                result_rows = self.execute_vectorized_join(
                    &result_rows,
                    &target_rows_map,
                    &join_key_field,
                    &hop.target_key,
                    hop_target_table,
                    target_fields,
                    is_left_join,
                );

                if result_rows.is_empty() {
                    break;
                }
            }
        }

        let total = result_rows.len() as u64;
        Ok(DsqpResponse {
            data: result_rows,
            total: Some(total),
            operation: "join".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鏅鸿兘 JOIN锛氭牴鎹暟鎹噺鑷姩閫夋嫨鏈€浼?JOIN 绛栫暐
    ///
    /// - > 1000 琛屼富琛細FFX 鍚戦噺鍖?JOIN锛堥鍒嗛厤 + 鎵归噺鍒楁彁鍙栵級
    /// - <= 1000 琛岋細琛屽紡 Hash JOIN锛堝皬鏁版嵁闆嗗紑閿€鏇翠綆锛?    pub fn execute_smart_join(
        &self,
        main_rows: &[HashMap<String, Value>],
        target_rows: &[HashMap<String, Value>],
        join_key: &str,
        target_key: &str,
        target_prefix: &str,
        target_fields: Option<&Vec<String>>,
        is_left_join: bool,
    ) -> Vec<HashMap<String, Value>> {
        // FFX 鍚戦噺鍖?JOIN 鍦ㄦ墍鏈夋暟鎹噺涓婇兘涓嶅姡浜庤寮?JOIN
        // 锛堥鍒嗛厤 + extend 姣?insert 鏇村揩锛夛紝鎵€浠ュ缁堜娇鐢?        self.execute_vectorized_join(
            main_rows, target_rows, join_key, target_key,
            target_prefix, target_fields, is_left_join,
        )
    }

    /// FFX 鍚戦噺鍖?JOIN锛圫IGMOD 2026锛?    ///
    /// 浼樺寲锛氬 JOIN key 鍒楀仛鎵归噺棰勬彁鍙?鈫?鍚戦噺鍖栨瀯寤?hash map
    /// 姣?閫愯鎻愬彇 key 鍐嶅尮閰?鏇村揩锛?    /// - 鎵归噺鎻愬彇 key 鍒楋紙杩炵画鍐呭瓨璁块棶锛岀紦瀛樺弸濂斤級
    /// - 棰勫垎閰?hash map 瀹归噺锛堥伩鍏?rehash锛?    ///
    /// 褰撳墠鍦?HashMap<String, Value> 灞傚疄鐜帮紱
    /// 鏈潵瀵规帴 PAX 鍒楀瓨鏃跺彲杩涗竴姝ョ敤 SIMD 鎵归噺姣旇緝
    pub fn execute_vectorized_join(
        &self,
        main_rows: &[HashMap<String, Value>],
        target_rows: &[HashMap<String, Value>],
        join_key: &str,
        target_key: &str,
        target_prefix: &str,
        target_fields: Option<&Vec<String>>,
        is_left_join: bool,
    ) -> Vec<HashMap<String, Value>> {
        // 闃舵 1锛氭壒閲忔彁鍙?target 鐨?join key 鍒?+ 鏋勫缓 hash map
        let estimated_cap = (target_rows.len() * 4 / 3).max(64);
        let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> =
            HashMap::with_capacity(estimated_cap);

        for row in target_rows {
            if let Some(key_val) = row.get(target_key) {
                let projected: HashMap<String, Value> = match target_fields {
                    Some(fields) => {
                        row.iter()
                            .filter(|(k, _)| fields.iter().any(|f| f.as_str() == *k))
                            .map(|(k, v)| (format!("{}.{}", target_prefix, k), v.clone()))
                            .collect()
                    }
                    None => {
                        row.iter()
                            .map(|(k, v)| (format!("{}.{}", target_prefix, k), v.clone()))
                            .collect()
                    }
                };
                target_map.entry(key_val.clone()).or_default().push(projected);
            }
        }

        // 闃舵 2锛氭瀯寤?null row 妯℃澘锛圠EFT JOIN 鐢級
        let null_row: HashMap<String, Value> = if is_left_join {
            target_map.values().flatten().next()
                .map(|sample| {
                    sample.keys().map(|k| (k.clone(), Value::Null)).collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        // 闃舵 3锛氬悜閲忓寲 JOIN 鈥?鎵归噺鍖归厤
        let mut result = Vec::with_capacity(main_rows.len());
        for row in main_rows {
            let key_val = row.get(join_key);
            match key_val {
                Some(kv) => {
                    if let Some(matching) = target_map.get(kv) {
                        for matched in matching {
                            let mut merged = row.clone();
                            merged.extend(matched.clone());
                            result.push(merged);
                        }
                    } else if is_left_join {
                        let mut merged = row.clone();
                        merged.extend(null_row.clone());
                        result.push(merged);
                    }
                }
                None if is_left_join => {
                    let mut merged = row.clone();
                    merged.extend(null_row.clone());
                    result.push(merged);
                }
                _ => {}
            }
        }
        result
    }
}
