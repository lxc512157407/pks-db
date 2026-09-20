//! ValScope 式蜕变测试（P2）：语义等价改写对 → 断言同结果
//!
//! 蜕变测试思路：不预言"正确结果长什么样"（oracle 问题），而是构造两条
//! **语义上必然等价**的路径，断言两边结果一致。任何不一致 = 真 bug
//! （或关系本身错误——需先证关系）。对 DSQP 这种自研协议，这比断言具体
//! 返回值更对症：能把过滤/分页/排序/投影/聚合/写语义的静默错乱全暴露。
//!
//! 蜕变关系清单（MR）：
//! - MR-1 分区并集：∀k 逐 pk 点查的并集 ≡ 全表扫客户端过滤
//! - MR-2 分页拼接：顺序 LIMIT/OFFSET 逐页取完拼接 ≡ 无分页一次取
//! - MR-3 排序对偶：ORDER BY id ASC ≡ reverse(ORDER BY id DESC)
//! - MR-4 投影分解：fields 投影取列 ≡ 全表扫客户端取同列
//! - MR-5 COUNT 聚合 ≡ 客户端计数
//! - MR-6 SUM/MAX/MIN 聚合 ≡ 客户端归约
//! - MR-7 Upsert 语义：upsert(k) ≡ 先查存在再 insert/update 的终态
//! - MR-8 删除-重插恢复：insert→delete→insert ≡ 单次 insert 的终态
//! - MR-9 引擎对偶：同一操作序列在 pax / bitcask 上终态行集一致
//!
//! 运行（无 feature 门控，主矩阵 --all-targets 自动覆盖）：
//! cargo test --test dsqp_metamorphic -- --test-threads=2

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, DsqpResponse,
    OrderBy, Pagination, SortDirection,
};
use pks_db::PksDb;
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// 共享单实例：逐 case 建实例会累积触发 Windows fail-fast（dsqp_meta_fuzz 教训），
/// 每 case 用独立表名隔离（表注册表增长无害）。
fn shared_db() -> &'static PksDb {
    static DB: OnceLock<PksDb> = OnceLock::new();
    DB.get_or_init(|| PksDb::open_memory().expect("open_memory"))
}

/// MR-9 专用：pax / bitcask 双引擎共享实例
fn engine_db(engine: &str) -> &'static PksDb {
    static PAX: OnceLock<PksDb> = OnceLock::new();
    static BITCASK: OnceLock<PksDb> = OnceLock::new();
    let cell = match engine {
        "pax" => &PAX,
        _ => &BITCASK,
    };
    cell.get_or_init(|| {
        pks_db::engine::PksDbBuilder::memory()
            .with_engine(engine)
            .build()
            .unwrap_or_else(|e| panic!("构建 {engine} 引擎失败: {e}"))
    })
}

static TABLE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 三列表 (id PK, a I64, b I64) 的 EntityDef（表名可变，供 fresh_table 与伴随表共用）
fn fresh_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "a".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "b".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 建表并返回表名。F1 后 RBAC fail-closed，DDL/写全走超管身份。
fn fresh_table(prefix: &str) -> String {
    let db = shared_db();
    let name = format!(
        "_meta_{}_{}",
        prefix,
        TABLE_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let entity = fresh_entity(&name);
    scope_with_auth_sync(Some(Principal::super_admin("meta")), None, || {
        db.create_table(entity).expect("create_table");
    });
    name
}

/// 行三元组：(id, a, b)。id 由生成端保证唯一。
type Row = (i64, i64, i64);

fn load_rows(db: &PksDb, table: &str, rows: &[Row]) {
    for &(id, a, b) in rows {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data: json!({"id": id, "a": a, "b": b}),
            ..Default::default()
        };
        scope_with_auth_sync(Some(Principal::super_admin("meta")), None, || {
            db.execute(&req)
        })
        .unwrap_or_else(|e| panic!("装载行 {id} 失败: {e}"));
    }
}

fn exec(db: &PksDb, req: &DsqpRequest) -> DsqpResponse {
    scope_with_auth_sync(Some(Principal::super_admin("meta")), None, || {
        db.execute(req)
    })
    .unwrap_or_else(|e| panic!("{:?} {} 失败: {e}", req.operation, req.table))
}

fn sel_all(db: &PksDb, table: &str) -> DsqpResponse {
    exec(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            ..Default::default()
        },
    )
}

fn sel_pk(db: &PksDb, table: &str, id: i64) -> DsqpResponse {
    exec(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            filters: std::collections::HashMap::from([("id".into(), json!(id))]),
            ..Default::default()
        },
    )
}

/// 按行提取 (id -> (a, b))。任何响应形态变化（多行/缺列）都会显式失败。
fn rows_by_id(resp: &DsqpResponse) -> BTreeMap<i64, (i64, i64)> {
    resp.data
        .iter()
        .map(|r| {
            let id = r.get("id").and_then(Value::as_i64).expect("行缺 id");
            let a = r.get("a").and_then(Value::as_i64).expect("行缺 a");
            let b = r.get("b").and_then(Value::as_i64).expect("行缺 b");
            (id, (a, b))
        })
        .collect()
}

/// 行集策略：a/b 任意，id 用 0..n 保证唯一（蜕变关系只关心相对结构）
fn row_set() -> impl Strategy<Value = Vec<Row>> {
    prop::collection::vec((any::<i64>(), any::<i64>().no_shrink()), 0..40).prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(|(i, (a, b))| (i as i64, a, b))
            .collect()
    })
}

/// 有界行集策略：a/b ∈ ±2^40（40 行求和 ≤ 2^46 < 2^53，f64 聚合无精度损失）
fn bounded_row_set() -> impl Strategy<Value = Vec<Row>> {
    prop::collection::vec(-2f64.powi(40) as i64..=(2f64.powi(40) as i64), 0..40).prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(|(i, a)| (i as i64, a, a ^ 0x5a5a))
            .collect()
    })
}

/// limit 策略：1..=6（usize，避免与 u64 字段的类型跳变）
fn limit_strategy() -> impl Strategy<Value = usize> {
    1usize..7
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// MR-1 分区并集：逐 pk 点查的并集 == 全表扫（表里只有这批行，故无需客户端过滤）
    #[test]
    fn mr1_partition_union(rows in row_set()) {
        let table = fresh_table("mr1");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let mut union = BTreeMap::new();
        for &(id, _, _) in &rows {
            let one = sel_pk(db, &table, id);
            union.extend(rows_by_id(&one));
        }
        let scan = rows_by_id(&sel_all(db, &table));
        prop_assert_eq!(union, scan);
    }

    /// MR-2 分页拼接：顺序 offset=0,L,2L.. 取完拼接 == 无分页一次取（PK 全序）
    #[test]
    fn mr2_pagination_concat(rows in row_set(), limit in limit_strategy()) {
        let table = fresh_table("mr2");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let unpaged = sel_all(db, &table);
        let total = unpaged.data.len() as u64;
        let mut paged_ids: Vec<i64> = Vec::with_capacity(total as usize);
        let mut offset = 0u64;
        loop {
            let page = exec(db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.clone(),
                pagination: Some(Pagination {
                    limit: limit as u64,
                    offset,
                }),
                ..Default::default()
            });
            let n = page.data.len() as u64;
            for r in &page.data {
                paged_ids.push(r.get("id").and_then(Value::as_i64).expect("行缺 id"));
            }
            if n < limit as u64 || offset + n >= total {
                break;
            }
            offset += n;
        }
        let unpaged_ids: Vec<i64> = unpaged
            .data
            .iter()
            .map(|r| r.get("id").and_then(Value::as_i64).expect("行缺 id"))
            .collect();
        // 全表无序 → 双侧都按排序后比较（PK 唯一，排序后是全序）
        let mut sorted_paged = paged_ids.clone();
        sorted_paged.sort_unstable();
        let mut sorted_unpaged = unpaged_ids.clone();
        sorted_unpaged.sort_unstable();
        prop_assert_eq!(sorted_paged, sorted_unpaged);
    }

    /// MR-3 排序对偶：ORDER BY id ASC 的行序列 == DESC 反转
    #[test]
    fn mr3_order_dual(rows in row_set()) {
        if rows.len() < 2 { return Ok(()); }
        let table = fresh_table("mr3");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let asc = exec(db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.clone(),
            order_by: vec![OrderBy {
                field: "id".into(),
                direction: SortDirection::Asc,
            
            nulls_first: None,}],
            ..Default::default()
        });
        let desc = exec(db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.clone(),
            order_by: vec![OrderBy {
                field: "id".into(),
                direction: SortDirection::Desc,
            
            nulls_first: None,}],
            ..Default::default()
        });
        let ids = |r: &DsqpResponse| -> Vec<i64> {
            r.data.iter().map(|row| row.get("id").and_then(Value::as_i64).expect("行缺 id")).collect()
        };
        let mut asc_ids = ids(&asc);
        let mut desc_ids = ids(&desc);
        desc_ids.reverse();
        prop_assert_eq!(&asc_ids, &desc_ids);
        // 同时验证 ASC 确实有序（否则对偶关系空转：无序 == 无序反转的假通过）
        let mut check_sorted = asc_ids.clone();
        check_sorted.sort_unstable();
        prop_assert_eq!(&asc_ids, &check_sorted);
        asc_ids.clear();
        let _ = asc_ids;
    }

    /// MR-4 投影分解：fields={t:["a"]} 的 a 值序列 == 全表扫客户端取 a
    #[test]
    fn mr4_projection(rows in row_set()) {
        let table = fresh_table("mr4");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let projected = exec(db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.clone(),
            fields: std::collections::HashMap::from([(table.clone(), vec!["a".to_string()])]),
            ..Default::default()
        });
        let full = sel_all(db, &table);
        let mut proj_a: Vec<i64> = projected
            .data
            .iter()
            .map(|r| r.get("a").and_then(Value::as_i64).expect("投影行缺 a"))
            .collect();
        proj_a.sort_unstable();
        let mut full_a: Vec<i64> = full
            .data
            .iter()
            .map(|r| r.get("a").and_then(Value::as_i64).expect("行缺 a"))
            .collect();
        full_a.sort_unstable();
        prop_assert_eq!(proj_a, full_a);
        // 投影只应含 a（服务端裁剪生效，不是取回全列再扔）
        if let Some(first) = projected.data.first() {
            prop_assert!(first.contains_key("a"));
            prop_assert!(!first.contains_key("b"), "投影应裁掉未请求列 b");
        }
    }

    /// MR-5 COUNT 聚合 == 客户端计数（空表归 0）
    #[test]
    fn mr5_count(rows in row_set()) {
        let table = fresh_table("mr5");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let agg = exec(db, &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: table.clone(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("cnt".into()),
                }],
                group_by: vec![],
                having: Default::default(),
            }),
            ..Default::default()
        });
        let got = agg
            .data
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(Value::as_i64)
            .expect("COUNT 结果缺 cnt 别名");
        prop_assert_eq!(got, rows.len() as i64);
    }

    /// MR-6 SUM/MAX/MIN 聚合 == 客户端归约（空表跳过：SUM 空集语义各库不一）。
    /// 引擎 Sum/Max/Min 走 f64（aggregate_helpers compute_agg_value_generic），
    /// 值域限 ±2^40：40 行求和 ≤ 2^46 < 2^53，f64 表示精确无舍入。
    #[test]
    fn mr6_reduce(rows in bounded_row_set().prop_filter("非空", |v| !v.is_empty())) {
        let table = fresh_table("mr6");
        let db = shared_db();
        load_rows(db, &table, &rows);

        let agg = exec(db, &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: table.clone(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![
                    AggregateField { function: AggregateFunction::Sum, field: Some("a".into()), alias: Some("s".into()) },
                    AggregateField { function: AggregateFunction::Max, field: Some("a".into()), alias: Some("mx".into()) },
                    AggregateField { function: AggregateFunction::Min, field: Some("a".into()), alias: Some("mn".into()) },
                ],
                group_by: vec![],
                having: Default::default(),
            }),
            ..Default::default()
        });
        let row = agg.data.first().expect("聚合无结果行");
        // 聚合值是 f64 JSON（as_i64 对浮点返回 None）——用 as_f64 取值
        let get = |k: &str| row.get(k).and_then(Value::as_f64).unwrap_or_else(|| panic!("缺 {k}"));
        let a_vals: Vec<i64> = rows.iter().map(|r| r.1).collect();
        prop_assert_eq!(get("s"), a_vals.iter().sum::<i64>() as f64);
        prop_assert_eq!(get("mx"), *a_vals.iter().max().unwrap() as f64);
        prop_assert_eq!(get("mn"), *a_vals.iter().min().unwrap() as f64);
    }

    /// MR-7 Upsert 语义：upsert 随机行的终态 == 手动查存在再 insert/update 的终态
    #[test]
    fn mr7_upsert_semantics(
        rows in row_set(),
        key in any::<i64>(),
        new_a in any::<i64>(),
    ) {
        let table = fresh_table("mr7");
        let db = shared_db();
        load_rows(db, &table, &rows);
        // 归一 key 到 [0, 2*rows.len()] ∪ {501}：一半命中已有行，一半插入新行
        let span = (rows.len() as i64) * 2;
        let key = if span > 0 { key.rem_euclid(span) } else { 501 };
        let new_b = 7;

        // 路径 A：单次 upsert
        let up = exec(db, &DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: table.clone(),
            data: json!({"id": key, "a": new_a, "b": new_b}),
            filters: std::collections::HashMap::from([("id".into(), json!(key))]),
            ..Default::default()
        });
        prop_assert!(up.status == "success", "upsert 应成功: {:?}", up.error);
        let after_upsert = rows_by_id(&sel_all(db, &table));

        // 路径 B：独立表上手动语义（查存在 → insert 或 update）
        let table_b = format!("{}_b", table);
        let db = shared_db();
        let entity_b = EntityDef { table_name: table_b.clone(), ..fresh_entity(&table_b) };
        scope_with_auth_sync(Some(Principal::super_admin("meta")), None, || {
            db.create_table(entity_b).expect("create_table b");
        });
        load_rows(db, &table_b, &rows);
        let exists = !sel_pk(db, &table_b, key).data.is_empty();
        let op = if exists { DsqpOperation::Update } else { DsqpOperation::Insert };
        exec(db, &DsqpRequest {
            operation: op,
            table: table_b.clone(),
            data: json!({"id": key, "a": new_a, "b": new_b}),
            filters: std::collections::HashMap::from([("id".into(), json!(key))]),
            ..Default::default()
        });
        let after_manual = rows_by_id(&sel_all(db, &table_b));
        prop_assert_eq!(after_upsert, after_manual);
    }

    /// MR-8 删除-重插恢复：insert→delete→insert(同值) 终态 == 单次 insert
    #[test]
    fn mr8_delete_reinsert(row in any::<(i64, i64, i64)>()) {
        let (id, a, b) = row;
        let db = shared_db();
        // 表名独立，路径 A/B 各一张，避免相互污染；fresh_table 已含建表
        let table = fresh_table("mr8");
        let table_b = fresh_table("mr8");
        let insert_req = |t: &str| DsqpRequest {
            operation: DsqpOperation::Insert,
            table: t.into(),
            data: json!({"id": id, "a": a, "b": b}),
            ..Default::default()
        };
        // 路径 A：insert → delete → insert
        exec(db, &insert_req(&table));
        exec(db, &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: table.clone(),
            filters: std::collections::HashMap::from([("id".into(), json!(id))]),
            ..Default::default()
        });
        let gone = sel_pk(db, &table, id);
        prop_assert!(gone.data.is_empty(), "删除后行应不可见");
        exec(db, &insert_req(&table));
        // 路径 B：单次 insert
        exec(db, &insert_req(&table_b));

        let final_a = rows_by_id(&sel_all(db, &table));
        let final_b = rows_by_id(&sel_all(db, &table_b));
        prop_assert_eq!(final_a, final_b);
    }

    /// MR-9 引擎对偶：同一批行装进 pax 与 bitcask，全表扫行集一致。
    /// 表名带序号：proptest 同进程多 case 复用引擎实例，固定表名会在
    /// 第二个 case 撞"表已存在"（create_table 拒绝覆盖）。
    #[test]
    fn mr9_engine_dual(rows in row_set()) {
        let seq = TABLE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pax = engine_db("pax");
        let pax_table = format!("_meta_mr9_pax_{seq}");
        let bc = engine_db("bitcask");
        let bc_table = format!("_meta_mr9_bc_{seq}");
        for (db, t) in [(pax, pax_table.as_str()), (bc, bc_table.as_str())] {
            let entity = fresh_entity(t);
            scope_with_auth_sync(Some(Principal::super_admin("meta")), None, || {
                db.create_table(entity).expect("engine create_table");
            });
        }
        load_rows(pax, &pax_table, &rows);
        load_rows(bc, &bc_table, &rows);
        let via_pax = rows_by_id(&sel_all(pax, &pax_table));
        let via_bitcask = rows_by_id(&sel_all(bc, &bc_table));
        prop_assert_eq!(via_pax, via_bitcask);
    }
}

/// 探针：ASC/DESC 两请求的缓存指纹必须不同（缓存串结果 bug 的回归守卫）。
/// 指纹相同 = DESC 命中 ASC 缓存 = 升序返回；此断言失败即回归。
#[test]
fn mr3x_cache_fp_isolates_direction() {
    let asc = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        order_by: vec![OrderBy {
            field: "id".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };
    let desc = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        order_by: vec![OrderBy {
            field: "id".into(),
            direction: SortDirection::Desc,
        
            nulls_first: None,}],
        ..Default::default()
    };
    let fp = |r: &DsqpRequest| {
        pks_db::cache::fingerprint_for_subject(
            &r.operation.to_string(),
            &r.table,
            &r.filters,
            &r.fields,
            "_",
            &r.order_by,
            r.pagination.as_ref(),
            r.distinct,
        )
    };
    assert_ne!(fp(&asc), fp(&desc), "ASC/DESC 指纹相同会串缓存结果");
    // 分页同理：limit 不同、offset 不同都必须隔离
    let p1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        pagination: Some(Pagination {
            limit: 5,
            offset: 0,
        }),
        ..Default::default()
    };
    let p2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        pagination: Some(Pagination {
            limit: 5,
            offset: 5,
        }),
        ..Default::default()
    };
    let p3 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        ..Default::default()
    };
    assert_ne!(fp(&p1), fp(&p2), "offset 不同必须隔离");
    assert_ne!(fp(&p1), fp(&p3), "无分页 vs 有分页必须隔离");
    let d1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "_fp_probe".into(),
        distinct: true,
        ..Default::default()
    };
    assert_ne!(fp(&p3), fp(&d1), "distinct 不同必须隔离");
}

/// 最小复现：3 行表 ORDER BY id DESC 应返回降序（剥离 proptest，直查引擎）。
#[test]
fn mr3y_minimal_desc_repro() {
    let db = shared_db();
    let table = fresh_table("mr3y");
    load_rows(db, &table, &[(5, 1, 1), (3, 2, 2), (9, 3, 3)]);
    let desc = exec(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.clone(),
            order_by: vec![OrderBy {
                field: "id".into(),
                direction: SortDirection::Desc,
            
            nulls_first: None,}],
            ..Default::default()
        },
    );
    let ids: Vec<i64> = desc
        .data
        .iter()
        .map(|r| r.get("id").and_then(Value::as_i64).expect("行缺 id"))
        .collect();
    assert_eq!(ids, vec![9, 5, 3], "DESC 应返回降序，实际 {ids:?}");
}
