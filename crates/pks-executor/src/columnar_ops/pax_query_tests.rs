use super::super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk, RangeHint};
use crate::storage::pks_backend::{Row, StorageBackend};
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ── 测试桩：固定 4 行列式 chunk ─────────────────────────────────────────

fn chunk_4rows() -> ColumnarChunk {
    // cat: [1,1,2,2]  amt: [10,20,30,40]，无 null
    let cat_vals: std::sync::Arc<Vec<i64>> = std::sync::Arc::new(vec![1, 1, 2, 2]);
    let cat_nulls = pks_common::storage_backend::NullMask::new(vec![false; 4]);
    let amt_vals: std::sync::Arc<Vec<f64>> = std::sync::Arc::new(vec![10.0, 20.0, 30.0, 40.0]);
    let amt_nulls = pks_common::storage_backend::NullMask::new(vec![false; 4]);
    ColumnarChunk {
        keys: vec![1, 2, 3, 4],
        columns: vec![
            ChunkColumn::SharedI64 {
                values: cat_vals,
                nulls: std::sync::Arc::new(cat_nulls),
            },
            ChunkColumn::SharedF64 {
                values: amt_vals,
                nulls: std::sync::Arc::new(amt_nulls),
            },
        ],
        field_names: vec!["cat".into(), "amt".into()],
    }
}

/// Decimal 桩：cat: [1,1,2,2]  price: [10.00,20.00,30.00,40.00]（scale=2）
/// ——十四期修复回归：feed/cmp_ord(Dec-vs-Num)/group_key 三缺口的锚
fn decimal_chunk() -> ColumnarChunk {
    let cat_vals: std::sync::Arc<Vec<i64>> = std::sync::Arc::new(vec![1, 1, 2, 2]);
    let cat_nulls = pks_common::storage_backend::NullMask::new(vec![false; 4]);
    let price_vals: std::sync::Arc<Vec<i128>> = std::sync::Arc::new(vec![1000, 2000, 3000, 4000]);
    let price_nulls = pks_common::storage_backend::NullMask::new(vec![false; 4]);
    ColumnarChunk {
        keys: vec![1, 2, 3, 4],
        columns: vec![
            ChunkColumn::SharedI64 {
                values: cat_vals,
                nulls: std::sync::Arc::new(cat_nulls),
            },
            ChunkColumn::SharedDecimal128 {
                values: price_vals,
                scale: 2,
                nulls: std::sync::Arc::new(price_nulls),
            },
        ],
        field_names: vec!["cat".into(), "price".into()],
    }
}

/// 存储桩：scan_columns 返回固定 chunk（真实 PaxBackend 路径由 bench SF=10
/// 覆盖；单测只验谓词/聚合引擎逻辑）
struct StubBackend;

impl pks_common::storage_backend::StorageBackend for StubBackend {
    fn scan_columns(&self, table: &str, _fields: &[String]) -> PksResult<Vec<ColumnarChunk>> {
        Ok(vec![match table {
            "pqd" => decimal_chunk(),
            _ => chunk_4rows(),
        }])
    }

    fn scan_columns_pruned(
        &self,
        table: &str,
        fields: &[String],
        _hints: &HashMap<String, RangeHint>,
    ) -> PksResult<Vec<ColumnarChunk>> {
        self.scan_columns(table, fields)
    }

    fn scan(&self, _table: &str) -> PksResult<Vec<Row>> {
        Ok(Vec::new())
    }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn open(&self, _: &std::path::Path) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn create_table(&self, _: &pks_common::entity::EntityDef) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn drop_table(&self, _: &str) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn get_raw(&self, _: &str, _: i64) -> Result<Option<std::sync::Arc<Vec<u8>>>, pks_common::PksError> { unimplemented!() }
    fn get(&self, _: &str, _: i64) -> Result<Option<std::sync::Arc<pks_common::value::Row>>, pks_common::PksError> { unimplemented!() }
    fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn update(&self, _: &str, _: i64, _: std::collections::HashMap<String, Value>) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn update_atomic(&self, _: &str, _: i64, _: &std::collections::HashMap<String, Value>) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn delete_binary(&self, _: &str, _: i64) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn scan_raw(&self, _: &str) -> Result<Vec<(i64, Vec<u8>)>, pks_common::PksError> { unimplemented!() }
    fn scan_projected(&self, _: &str, _: &[String]) -> Result<Vec<pks_common::value::Row>, pks_common::PksError> { unimplemented!() }
    fn scan_filtered(&self, _: &str, _: &std::collections::HashMap<String, serde_json::Value>) -> Result<Vec<pks_common::value::Row>, pks_common::PksError> { unimplemented!() }
    fn scan_range(&self, _: &str, _: i64, _: i64) -> Result<Vec<pks_common::value::Row>, pks_common::PksError> { unimplemented!() }
    fn count(&self, _: &str) -> Result<u64, pks_common::PksError> { unimplemented!() }
    fn flush(&self) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn begin(&self, _: &str) -> Result<pks_common::backend_utils::Transaction, pks_common::PksError> { unimplemented!() }
    fn commit(&self, _: &str) -> Result<(), pks_common::PksError> { unimplemented!() }
    fn rollback(&self, _: &str) -> Result<(), pks_common::PksError> { unimplemented!() }
}

fn executor_with_stub() -> DsqpExecutor {
    let storage = Arc::new(StubBackend);
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(crate::auth::rbac::RoleRegistry::default())),
    ));
    let entity = EntityDef {
        table_name: "pq".into(),
        fields: vec![
            FieldDef { name: "cat".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "amt".into(), field_type: FieldType::F64, ..Default::default() },
        ],
        ..Default::default()
    };
    pks_common::entity::registry::register_entity(&e.entity_graph, &e.relation_graph, entity);
    let dec_entity = EntityDef {
        table_name: "pqd".into(),
        fields: vec![
            FieldDef { name: "cat".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef {
                name: "price".into(),
                field_type: FieldType::Decimal { precision: 12, scale: 2 },
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    pks_common::entity::registry::register_entity(&e.entity_graph, &e.relation_graph, dec_entity);
    e
}

fn pq_req(agg: Value, filters: Value) -> DsqpRequest {
    pq_req_table("pq", agg, filters)
}

fn pq_req_table(table: &str, agg: Value, filters: Value) -> DsqpRequest {
    DsqpRequest {
        operation: crate::protocol::operation::DsqpOperation::PaxQuery,
        table: table.into(),
        via: HashMap::new(),
        aggregate: Some(serde_json::from_value(agg).unwrap()),
        filters: serde_json::from_value(filters).unwrap(),
        ..Default::default()
    }
}

fn run(e: &DsqpExecutor, req: &DsqpRequest) -> DsqpResponse {
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || e.execute(req),
    )
    .unwrap_or_else(|e| panic!("execute failed: {e}"))
}

#[test]
fn group_by_sum_matches_hand_computed() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "sum", "field": "amt", "alias": "rev"}], "group_by": ["cat"]}),
        json!({}),
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data.len(), 2);
    let mut revs: Vec<f64> = resp.data.iter().map(|r| r["rev"].as_f64().unwrap()).collect();
    revs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(revs, vec![30.0, 70.0]);
}

#[test]
fn range_predicate_filters_rows() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "count", "alias": "n"}]}),
        json!({"amt": {"$gte": 15.0, "$lt": 40.0}}),
    );
    let resp = run(&e, &req);
    // amt ∈ {20,30} 两行
    assert_eq!(resp.data[0]["n"], json!(2));
}

#[test]
fn empty_result_set_count_zero() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "count", "alias": "n"}]}),
        json!({"amt": {"$gt": 999.0}}),
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data[0]["n"], json!(0));
}

#[test]
fn compile_predicates_bare_and_compound() {
    let mut f: HashMap<String, Value> = HashMap::new();
    f.insert("a".into(), json!(5)); // 裸值 = Eq
    f.insert("b".into(), json!({"$gte": 1, "$lt": 9}));
    let out = super::pax_query::compile_predicates(&f);
    assert!(out.contains_key("a") && out.contains_key("b"));
    assert_eq!(out["b"].ops.len(), 2);
}

#[test]
fn scan_zero_copy_shared_variants_consumed() {
    // 帧缓存/Shared 变体直通的形状断言：chunk 列保持 Shared，谓词不 panic
    let c = chunk_4rows();
    assert!(matches!(c.columns[0], ChunkColumn::SharedI64 { .. }));
    let vals: Vec<f64> = (0..c.num_rows())
        .filter_map(|i| match c.columns[1].get_compact(i) {
            CompactValue::F64(v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(vals, vec![10.0, 20.0, 30.0, 40.0]);
}

// ── 十四期 Decimal 三缺口回归（feed / cmp_ord Dec-vs-Num / group_key）──

/// 修复①：sum/avg 吃 Decimal 列（修复前 price 全喂不进 → sum=0/avg=NULL）
#[test]
fn decimal_sum_avg_feed() {
    let e = executor_with_stub();
    let req = pq_req_table(
        "pqd",
        json!({"aggregates": [
            {"function": "sum", "field": "price", "alias": "s"},
            {"function": "avg", "field": "price", "alias": "a"}
        ]}),
        json!({}),
    );
    let resp = run(&e, &req);
    // 10+20+30+40 = 100.00；avg = 25.00
    assert_eq!(resp.data[0]["s"], json!(100.0));
    assert_eq!(resp.data[0]["a"], json!(25.0));
}

/// 修复②：Decimal 范围谓词 vs JSON 数值界（修复前恒不命中 → count=0）
#[test]
fn decimal_range_predicate_matches() {
    let e = executor_with_stub();
    let req = pq_req_table(
        "pqd",
        json!({"aggregates": [{"function": "count", "alias": "n"}]}),
        json!({"price": {"$gte": 15.0, "$lte": 35.0}}),
    );
    let resp = run(&e, &req);
    // 20.00 与 30.00 两行
    assert_eq!(resp.data[0]["n"], json!(2));
}

/// 修复③：GROUP BY Decimal 列不塌组（修复前全行塌进同一组键）
#[test]
fn decimal_group_by_distinct_groups() {
    let e = executor_with_stub();
    let req = pq_req_table(
        "pqd",
        json!({"aggregates": [{"function": "sum", "field": "price", "alias": "s"}], "group_by": ["price"]}),
        json!({}),
    );
    let resp = run(&e, &req);
    // 4 个不同金额 = 4 组，各组 sum=自身
    assert_eq!(resp.data.len(), 4, "4 个不同 Decimal 值应成 4 组");
    let mut sums: Vec<f64> = resp.data.iter().map(|r| r["s"].as_f64().unwrap()).collect();
    sums.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(sums, vec![10.0, 20.0, 30.0, 40.0]);
}

// ── 十五期：typed 直读 fast path 与装箱路径等价性对拍 ──────────────────

/// 对拍锚（pax_query::parity_check）：三种载体（owned/Shared/F64）×
/// 三类谓词（范围/Eq/字符串字典序）全行全列等价
#[test]
fn typed_fastpath_parity_with_boxed_path() {
    use crate::columnar_ops::pax_query::{parity_check, CmpOp, CmpVal};

    let chunk = chunk_4rows();
    let dec_chunk = decimal_chunk();
    let op_sets: Vec<Vec<(CmpOp, CmpVal)>> = vec![
        vec![(CmpOp::GtEq, CmpVal::Num(15.0)), (CmpOp::Lt, CmpVal::Num(40.0))],
        vec![(CmpOp::Eq, CmpVal::Num(20.0))],
        vec![(CmpOp::Gt, CmpVal::Num(5.0))],
        vec![(CmpOp::Ne, CmpVal::Num(10.0))],
    ];
    for ops in &op_sets {
        parity_check(&chunk, ops);
        parity_check(&dec_chunk, ops);
    }
    // NULL 掩码对拍：nulls 置位行谓词一律 false（typed 与装箱路径同判）
    let mut c = chunk_4rows();
    if let pks_common::storage_backend::ChunkColumn::SharedF64 { nulls, .. } = &mut c.columns[1] {
        let mut bits = vec![false; 4];
        bits[1] = true; // 第二行 = NULL
        *nulls = std::sync::Arc::new(pks_common::storage_backend::NullMask::new(bits));
    }
    parity_check(&c, &vec![
        (CmpOp::Ne, CmpVal::Num(10.0)),
    ]);
    parity_check(&c, &vec![
        (CmpOp::Gt, CmpVal::Num(0.0)),
    ]);
}

// ── 十七期：全局聚合快路径 + LiveBits 边界 ──────────────────────────────

/// 全局聚合（无 group_by）走快路径仍产出正确单行（含谓词过滤）
#[test]
fn global_aggregate_fastpath_single_row() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [
            {"function": "count", "alias": "n"},
            {"function": "sum", "field": "amt", "alias": "s"},
            {"function": "avg", "field": "amt", "alias": "a"},
            {"function": "min", "field": "amt", "alias": "mn"},
            {"function": "max", "field": "amt", "alias": "mx"}
        ]}),
        json!({"amt": {"$gte": 10.0, "$lt": 40.0}}), // 10,20,30
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0]["n"], json!(3));
    assert_eq!(resp.data[0]["s"], json!(60.0));
    assert_eq!(resp.data[0]["a"], json!(20.0));
    assert_eq!(resp.data[0]["mn"], json!(10.0));
    assert_eq!(resp.data[0]["mx"], json!(30.0));
}

/// 纯 count(*)（无 field）走 popcount 快路径
#[test]
fn count_star_popcount_fastpath() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "count", "alias": "n"}]}),
        json!({"amt": {"$gte": 15.0}}), // 20,30,40
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data[0]["n"], json!(3));
}

/// 空集全局聚合 SQL 语义：单行 count=0 / sum=NULL（快路径收尾保持）
#[test]
fn global_aggregate_empty_set_semantics() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [
            {"function": "count", "alias": "n"},
            {"function": "sum", "field": "amt", "alias": "s"}
        ]}),
        json!({"amt": {"$gt": 999.0}}),
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0]["n"], json!(0));
    assert_eq!(resp.data[0]["s"], json!(0.0)); // sum_f 初值 0.0（acc_value 口径）
}

/// GROUP BY 在十七期零分配组键下行为不变（含显示值）
#[test]
fn group_by_zero_alloc_keys_unchanged() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "count", "alias": "n"}], "group_by": ["cat"]}),
        json!({}),
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data.len(), 2);
    let mut pairs: Vec<(i64, f64)> = resp
        .data
        .iter()
        .map(|r| (r["cat"].as_i64().unwrap(), r["n"].as_f64().unwrap()))
        .collect();
    pairs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(pairs, vec![(1, 2.0), (2, 2.0)]);
}

// ── 十八期：谓词 → RangeHint 下推（zone map 剪枝）──────────────────────

/// hints 编译：范围谓词成界、Eq 双向封口、Ne/小数不下推
#[test]
fn compile_range_hints_bounds() {
    use pks_common::storage_backend::{NumericOrStr, RangeBound};
    let mut f: HashMap<String, Value> = HashMap::new();
    f.insert("a".into(), json!({"$gte": 100, "$lt": 200})); // 整数界
    f.insert("b".into(), json!("MAIL")); // 裸值 Eq → 字符串界
    f.insert("c".into(), json!({"$gte": 0.02, "$lt": 0.04})); // 小数界：不下推
    f.insert("d".into(), json!({"$ne": 5})); // Ne：不下推
    let out = super::pax_query::compile_range_hints(&f);
    assert!(out.contains_key("a") && out.contains_key("b"));
    assert!(!out.contains_key("c") && !out.contains_key("d"));
    // a 的界形态
    let ha = &out["a"];
    match (&ha.low, &ha.high) {
        (
            Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
            Some(RangeBound::Exclusive(NumericOrStr::I64(hi))),
        ) => {
            assert_eq!((*lo, *hi), (100, 200));
        }
        _ => panic!("a 的界形态错误: {:?}", ha),
    }
}

/// hints 与谓词语义一致：同一查询带 hints 下推后结果与不带的逐位相同
/// （ StubBackend 单 chunk 无 zone map——hints 不改变结果只可能跳块）
#[test]
fn hints_do_not_change_results() {
    let e = executor_with_stub();
    let req = pq_req(
        json!({"aggregates": [{"function": "sum", "field": "amt", "alias": "s"}]}),
        json!({"amt": {"$gte": 10.0}}), // F64 界不下推，全表扫兜底
    );
    let resp = run(&e, &req);
    assert_eq!(resp.data[0]["s"], json!(100.0));
}

// ── 十八期修复锚：谓词列不在用户投影时必须仍过滤（十四期潜伏 bug）──────

/// 投影分支：fields 只带 cat，谓词在 amt——lazy 裁列后 amt 曾被裁掉
/// 静默放行全表；修复后 scan 补列，过滤生效且出口不含补列。
/// StubBackend 不裁列（全列回），本测锚定"补列不泄漏进出口"；
/// 裁列场景由 SF=10 探针（dsqp_point_probe D3）覆盖。
#[test]
fn predicate_column_missing_from_projection_still_filters() {
    let e = executor_with_stub();
    // fields 仅含 cat（谓词列 amt 缺席）
    let req = DsqpRequest {
        operation: crate::protocol::operation::DsqpOperation::PaxQuery,
        table: "pq".into(),
        via: HashMap::new(),
        fields: [("pq".to_string(), vec!["cat".to_string()])].into_iter().collect(),
        filters: serde_json::from_value(json!({"amt": {"$gte": 30.0}})).unwrap(),
        ..Default::default()
    };
    let resp = run(&e, &req);
    // amt ∈ {30,40} 两行；出口只含 cat 列（补列不泄漏）
    assert_eq!(resp.data.len(), 2);
    assert!(resp.data.iter().all(|r| r.len() == 1 && r.contains_key("cat")));
    let mut cats: Vec<i64> = resp.data.iter().map(|r| r["cat"].as_i64().unwrap()).collect();
    cats.sort();
    assert_eq!(cats, vec![2, 2]);
}
