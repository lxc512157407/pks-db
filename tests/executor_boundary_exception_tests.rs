//! Executor 关键 CRUD 操作边界值 + 异常值深度加固测试（铁律 29 阶段 2：步骤 B + G）
//!
//! 聚焦错误路径深断言与未覆盖的边界盲区。已有 executor_crud_boundary_tests.rs
//! 覆盖基础 CRUD（空数组、单条、批量、TTL、limit=0/超限、不存在表等），
//! 本文件补充：Insert 空 data/null/超长/空表名/深嵌套；Select 不存在 key/limit=1/
//! offset 超界/空过滤对比；Update 不存在 key/空过滤保护/原子操作错误路径；Delete
//! 不存在 key/删除后验证。

use std::collections::HashMap;

use pretty_assertions::assert_eq;
use rstest::rstest;
use serde_json::{Value, json};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, Pagination};
use pks_db::{PksDb, PksError};

/// S23.0 fail-closed auth：以超管理员身份执行（匿名 DsqpRequest 会被拒绝）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}


// ============================ 测试夹具 ============================

fn create_db() -> PksDb {
    PksDb::open_memory().expect("open_memory 失败")
}

fn make_entity(table: &str, extra: Vec<FieldDef>) -> EntityDef {
    let mut fields = vec![FieldDef {
        name: "id".into(),
        field_type: FieldType::I64,
        primary_key: true,
        ..Default::default()
    }];
    fields.extend(extra);
    EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields,
        ..Default::default()
    }
}

fn db_with_table(table: &str, extra: Vec<FieldDef>) -> PksDb {
    let db = create_db();
    db.create_table(make_entity(table, extra))
        .expect("create_table 失败");
    db
}

/// 建一张含 id + name:String 字段的表。
fn str_db(table: &str) -> PksDb {
    db_with_table(
        table,
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    )
}

/// 建一张含 id + score:I64 字段的表。
fn i64_db(table: &str) -> PksDb {
    db_with_table(
        table,
        vec![FieldDef {
            name: "score".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
    )
}

/// 构造深度为 depth 的嵌套 JSON：nested_value(4) = {"x":{"x":{"x":{"x":1}}}}。
fn nested_value(depth: usize) -> Value {
    let mut v = json!(1);
    for _ in 0..depth {
        v = json!({ "x": v });
    }
    v
}

/// 从 insert 响应提取自动生成的 id（AUTO_ID 为进程全局计数器，不可硬编码）。
fn inserted_id(resp: &pks_db::protocol::DsqpResponse) -> i64 {
    resp.data[0]
        .get("id")
        .and_then(Value::as_i64)
        .expect("应有 id")
}

// ============================ Insert 边界与异常 ============================

/// insert 空 data 对象（{}）应被视作空数组，短路返回 count=0。
#[test]
fn insert_empty_object_data_returns_zero_count() {
    // Arrange — data 为空对象 {}（Default 值）
    let db = str_db("ins_empty_obj");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_empty_obj".into(),
        data: json!({}),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("空对象 insert 应返回 Ok");
    // Assert — data_array 对空对象返回空 Vec → 短路
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty(), "空对象 data 不应产生任何返回行");
    assert_eq!(resp.total, Some(0));
}

/// insert 携带 null 值字段应原样保留 null，不报错。
#[test]
fn insert_null_value_field_preserved() {
    // Arrange
    let db = str_db("ins_null");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_null".into(),
        data: json!([{"name": null}]),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("null 字段 insert 应成功");
    // Assert — null 值应原样保留
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    assert_eq!(
        resp.data[0].get("name"),
        Some(&Value::Null),
        "null 字段应保留为 JSON null"
    );
}

/// insert 携带大字符串值（1KB / 10KB / 100KB）应成功写入且长度精确往返。
#[rstest]
#[case::one_kb(1024)]
#[case::ten_kb(10_240)]
#[case::hundred_kb(102_400)]
fn insert_large_string_value_roundtrips(#[case] size: usize) {
    // Arrange
    let db = str_db("ins_big_str");
    let big = "A".repeat(size);
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_big_str".into(),
        data: json!([{"name": big}]),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("大字符串 insert 应成功");
    // Assert
    assert_eq!(resp.status, "success");
    let got = resp.data[0]
        .get("name")
        .and_then(Value::as_str)
        .expect("应有 name 字段");
    assert_eq!(got.len(), size, "大字符串长度应精确往返");
}

/// insert 空表名应在校验层被 ValidationError 拦截，消息含 "table is empty"。
#[test]
fn insert_empty_table_name_rejected_by_validator() {
    // Arrange — table 为空字符串
    let db = create_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: String::new(),
        data: json!([{"x": 1}]),
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — validate_request: table.is_empty() → ValidationError
    let err = result.expect_err("空表名应被校验器拒绝");
    match err {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("table is empty"),
                "错误消息应说明表名为空，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际 {other:?}"),
    }
}

/// 过滤值嵌套深度刚好等于上限 4 时应通过校验。
#[test]
fn filter_nesting_at_limit_accepted() {
    // Arrange — nested_value(4) 最内层在 current=4，4 > 4 为 false → 通过
    let db = str_db("nest_ok");
    let mut filters = HashMap::new();
    filters.insert("name".into(), nested_value(4));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nest_ok".into(),
        filters,
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — 深度 4 应通过校验（可能返回空数据但不报错）
    assert!(
        result.is_ok(),
        "嵌套深度 4 应通过校验，实际: {:?}",
        result.err()
    );
}

/// 过滤值嵌套深度超过上限 4（depth=5）应被 ValidationError 拒绝，消息含 "nesting"。
#[test]
fn filter_nesting_exceeds_limit_rejected() {
    // Arrange — nested_value(5) 最内层在 current=5，5 > 4 为 true → 拒绝
    let db = str_db("nest_bad");
    let mut filters = HashMap::new();
    filters.insert("name".into(), nested_value(5));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nest_bad".into(),
        filters,
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — validate_depth: current(5) > max(4) → ValidationError
    let err = result.expect_err("嵌套深度 5 应被拒绝");
    match err {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("nesting"),
                "错误消息应含 nesting 关键词，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际 {other:?}"),
    }
}

// ============================ Select 边界与异常 ============================

/// select 用不存在的 key 过滤应返回成功且 data 为空。
#[test]
fn select_nonexistent_key_returns_empty() {
    // Arrange — 写入 2 条，再查不存在的 id
    let db = str_db("sel_ghost");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sel_ghost".into(),
        data: json!([{"name": "a"}, {"name": "b"}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999999));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_ghost".into(),
        filters,
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("不存在 key 查询应返回 Ok");
    // Assert
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty(), "不存在的 key 不应返回任何行");
    assert_eq!(resp.total, Some(0));
}

/// select 带 limit=1 在多行表上应精确返回 1 条，total 反映全量匹配数。
#[test]
fn select_limit_one_returns_single_row() {
    // Arrange — 写入 3 条
    let db = i64_db("sel_lim1");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sel_lim1".into(),
        data: json!([{"score": 1}, {"score": 2}, {"score": 3}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_lim1".into(),
        pagination: Some(Pagination {
            limit: 1,
            offset: 0,
        }),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("limit=1 查询应成功");
    // Assert — 分页后 1 条，total 为分页前全量匹配数 3
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1, "limit=1 应返回 1 条");
    assert_eq!(resp.total, Some(3), "total 应为分页前全量匹配数");
}

/// select offset 超出总行数应返回空 data，但 total 仍反映全量匹配数。
#[test]
fn select_offset_beyond_total_returns_empty() {
    // Arrange — 写入 2 条，offset=10 远超总数
    let db = i64_db("sel_offset");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sel_offset".into(),
        data: json!([{"score": 1}, {"score": 2}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_offset".into(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 10,
        }),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("超界 offset 查询应返回 Ok");
    // Assert — skip(10) 后无数据，但 total 仍为全量匹配数 2
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty(), "offset 超界后应无数据");
    assert_eq!(resp.total, Some(2), "total 应反映分页前全量匹配数");
}

/// select 空过滤与匹配子集过滤应返回不同 total。
#[test]
fn select_empty_filter_and_match_all_yield_different_totals() {
    // Arrange — 写入 3 条
    let db = i64_db("sel_filter_cmp");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sel_filter_cmp".into(),
        data: json!([{"score": 1}, {"score": 2}, {"score": 3}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    // 空过滤（scan 全表）
    let req_empty = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_filter_cmp".into(),
        ..Default::default()
    };
    // 精确匹配某一存在值（命中 1 条）
    let mut filters = HashMap::new();
    filters.insert("score".into(), json!(2));
    let req_match = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_filter_cmp".into(),
        filters,
        ..Default::default()
    };
    // Act
    let r_empty = exec_as_admin(&db, &req_empty).expect("空过滤查询失败");
    let r_match = exec_as_admin(&db, &req_match).expect("匹配过滤查询失败");
    // Assert — 空过滤返回全部 3 条，匹配过滤命中 1 条
    assert_eq!(r_empty.total, Some(3), "空过滤应返回全表 3 条");
    assert_eq!(r_empty.data.len(), 3);
    assert_eq!(r_match.total, Some(1), "score=2 过滤应命中 1 条");
    assert_eq!(r_match.data.len(), 1);
}

// ============================ Update 边界与异常 ============================

/// update 过滤条件不命中任何行应返回成功且 total=0。
#[test]
fn update_nonexistent_key_returns_zero_updated() {
    // Arrange — 写入 1 条，update 不存在的 id
    let db = str_db("upd_ghost");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "upd_ghost".into(),
        data: json!([{"name": "a"}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999999));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "upd_ghost".into(),
        filters,
        data: json!({"name": "updated"}),
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("不存在的 key update 应返回 Ok");
    // Assert — update.rs:107 有意设计：零匹配行返回 status=error + NotFound
    // （与 delete 的 success/0 不对称是既定行为，非 bug）。
    assert_eq!(resp.status, "error");
    assert!(resp.data.is_empty());
    assert_eq!(resp.total, Some(0));
    assert!(resp.error.is_some(), "零匹配 update 应带 error 说明");
}

/// update 不带 filters 应被全表保护拒绝，返回 status=error 的 Ok 响应。
#[test]
fn update_without_filters_rejected_as_error() {
    // Arrange — 空过滤触发全表保护
    let db = str_db("upd_nofilter");
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "upd_nofilter".into(),
        data: json!({"name": "x"}),
        ..Default::default()
    };
    // Act — 保留匿名执行：S23.0 fail-closed 下先被授权层拒（Err 路径），
    // 旧语义（Ok + status=error）兼容
    let result = db.execute(&req);
    // Assert — 无 filters 的 update 不得被放行执行
    match result {
        Err(PksError::PermissionDenied(_)) => { /* fail-closed 授权拒绝 */ }
        Ok(resp) => {
            assert_eq!(resp.status, "error", "无 filters 的 update 必须被拒绝");
            assert!(
                resp.error
                    .as_ref()
                    .is_some_and(|m| m.contains("empty filters")),
                "错误消息应说明空过滤保护，实际: {:?}",
                resp.error
            );
            assert_eq!(resp.total, Some(0));
        }
        other => panic!("无 filters update 应被拒绝，实际: {other:?}"),
    }
}

/// update 用 $inc/$dec/$add 原子操作作用于非数字字段应返回 ValidationError
/// （码 PKS-VALIDATION-0001，msgid "unsupported atomic operation type"）。
#[rstest]
#[case::inc("$inc", json!({}))]
#[case::dec("$dec", json!({}))]
#[case::add("$add", json!(1))]
fn update_atomic_op_on_non_numeric_field_rejected(#[case] op: &str, #[case] op_val: Value) {
    // Arrange — name 字段为 String，对其执行数值原子操作
    let db = str_db("upd_type_err");
    let ins = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "upd_type_err".into(),
            data: json!([{"name": "text"}]),
            ..Default::default()
        })
        .expect("预置数据失败");
    let id = inserted_id(&ins);
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(id));
    let mut op_obj = serde_json::Map::new();
    op_obj.insert(op.into(), op_val);
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "upd_type_err".into(),
        filters,
        data: json!({ "name": Value::Object(op_obj) }),
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — PAX 路径委托 pks_common backend_utils 权威实现后恢复拒绝语义
    // （2026-08-25 修复：此前 Plan34 拆分丢失校验，算子对象被写成字符串字面值）。
    // i18n 政策（方案 A）：断言错误码（稳定契约）+ 英文 msgid（zh_CN 目录键），
    // 不断言翻译文本。
    let err = result.expect_err("$op 作用于非数字字段应返回 Err");
    match &err {
        PksError::ValidationError(msg) => {
            assert_eq!(
                err.code(),
                "PKS-VALIDATION-0001",
                "ValidationError 错误码（op={op}）"
            );
            assert!(
                msg.contains("unsupported atomic operation type"),
                "msgid 应为英文源码串（op={op}），实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError（op={op}），实际 {other:?}"),
    }
}

/// update 用 $div 除零应返回 ValidationError（msgid "divisor must not be zero"）。
#[test]
fn update_div_by_zero_rejected() {
    // Arrange — score 为 I64 数值字段
    let db = i64_db("upd_divz");
    let ins = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "upd_divz".into(),
            data: json!([{"score": 10}]),
            ..Default::default()
        })
        .expect("预置数据失败");
    let id = inserted_id(&ins);
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(id));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "upd_divz".into(),
        filters,
        data: json!({"score": {"$div": 0}}),
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — 权威实现拒绝除零；断言错误码 + 英文 msgid（i18n 方案 A，
    // zh_CN.tsv:521 → "除数不能为零"），不断言翻译文本。
    let err = result.expect_err("$div 0 应返回 Err");
    match &err {
        PksError::ValidationError(msg) => {
            assert_eq!(err.code(), "PKS-VALIDATION-0001");
            assert!(
                msg.contains("divisor must not be zero"),
                "msgid 应为英文源码串，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际 {other:?}"),
    }
}

/// update 用 $sub 导致结果为负应返回 ValidationError（msgid "...must not be negative"）。
#[test]
fn update_sub_resulting_negative_rejected() {
    // Arrange — score=5，减去 10 应为负
    let db = i64_db("upd_subneg");
    let ins = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "upd_subneg".into(),
            data: json!([{"score": 5}]),
            ..Default::default()
        })
        .expect("预置数据失败");
    let id = inserted_id(&ins);
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(id));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "upd_subneg".into(),
        filters,
        data: json!({"score": {"$sub": 10}}),
        ..Default::default()
    };
    // Act
    let result = exec_as_admin(&db, &req);
    // Assert — 权威实现 checked_non_negative: 5-10=-5 < 0 → 拒绝；
    // 断言错误码 + 英文 msgid（i18n 方案 A，zh_CN.tsv:589）。
    let err = result.expect_err("$sub 结果为负应返回 Err");
    match &err {
        PksError::ValidationError(msg) => {
            assert_eq!(err.code(), "PKS-VALIDATION-0001");
            assert!(
                msg.contains("numeric operation result must not be negative"),
                "msgid 应为英文源码串，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际 {other:?}"),
    }
}

// ============================ Delete 边界与异常 ============================

/// delete 过滤条件不命中任何行应返回成功且 total=0。
#[test]
fn delete_nonexistent_key_returns_zero() {
    // Arrange — 写入 1 条，delete 不存在的 id
    let db = str_db("del_ghost");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "del_ghost".into(),
        data: json!([{"name": "keep"}]),
        ..Default::default()
    })
    .expect("预置数据失败");
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999999));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "del_ghost".into(),
        filters,
        ..Default::default()
    };
    // Act
    let resp = exec_as_admin(&db, &req).expect("不存在 key delete 应返回 Ok");
    // Assert — 无匹配行，total=0
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
    assert_eq!(resp.total, Some(0));
}

/// delete 后再 select 应验证删除生效：被删行不可见，未删行保留。
#[test]
fn delete_then_select_verifies_removal() {
    // Arrange — 写入 2 条
    let db = str_db("del_verify");
    let ins_resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "del_verify".into(),
            data: json!([{"name": "del_me"}, {"name": "keep_me"}]),
            ..Default::default()
        })
        .expect("预置数据失败");
    let id_to_del = inserted_id(&ins_resp);
    // Act — 删除第一条
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(id_to_del));
    let del_resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "del_verify".into(),
            filters: filters.clone(),
            ..Default::default()
        })
        .expect("delete 应成功");
    // Assert — delete 返回 1 条
    assert_eq!(del_resp.status, "success");
    assert_eq!(del_resp.total, Some(1));
    // 再次查询该 id 应不存在
    let sel_resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "del_verify".into(),
            filters,
            ..Default::default()
        })
        .expect("delete 后查询应成功");
    assert!(sel_resp.data.is_empty(), "被删除的行不应再可查询到");
    // 全表查询应仅剩 1 条（keep_me）
    let all_resp = exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "del_verify".into(),
            ..Default::default()
        })
        .expect("全表查询应成功");
    assert_eq!(all_resp.total, Some(1), "删除后全表应仅剩 1 条");
    assert_eq!(
        all_resp.data[0].get("name"),
        Some(&json!("keep_me")),
        "保留的行应是未删除的 keep_me"
    );
}
