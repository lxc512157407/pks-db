//! plan51 P0 列式直通收益基准（release，--ignored 手动跑）。
//!
//! A/B：裸全表 select + response_format=arrow。直通命中（守卫全过）vs
//! 强制回退老路径（挂一个 fields 投影使守卫不命中，同数据同出口）。
//! 行列结构效仿 §四 simd-json bench 的 10 列宽行。
//! 运行：`cargo test --release -p pks-executor --lib --features payload_formats p0_passthrough_bench -- --ignored --nocapture`

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::sync::Arc;

fn wide_executor(rows: i64) -> DsqpExecutor {
    let storage = Arc::new(pks_storage::pax_backend::PaxBackend::new());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "wpt".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "score".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "active".into(), field_type: FieldType::Bool, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("wpt".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            for i in 1..=rows {
                let mut r = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "wpt".into(),
                    ..Default::default()
                };
                r.data = json!({"id": i, "score": i as f64 * 1.5, "active": i % 2 == 0, "name": format!("row-{i}")});
                let resp = e.execute(&r).unwrap();
                assert!(resp.error.is_none(), "{:?}", resp.error);
            }
        },
    );
    e
}

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
#[ignore = "plan51 release 基准（手动跑）"]
fn p0_passthrough_bench() {
    let e = wide_executor(9_999);

    let bare = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "wpt".into(),
        response_format: Some("arrow".into()),
        ..Default::default()
    };
    let mut forced_old = bare.clone();
    // fields 投影全列（值等价）→ 守卫不命中 → 老路径
    forced_old.fields.insert(
        "wpt".into(),
        vec!["id".into(), "score".into(), "active".into(), "name".into()],
    );

    // 全局 admin scope 包两路径（与真实请求同身份链）
    let run = |req: &DsqpRequest| -> u128 {
        // 精确值结果缓存每轮清空（dispatch.rs get_result 命中即回放，
        // 不清则测的是缓存而非查询路径——首轮 5µs 假基准实锤）
        e.cache_manager.clear_results();
        let t = std::time::Instant::now();
        let resp = crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || e.execute(req),
        )
        .unwrap();
        assert!(resp.error.is_none());
        assert!(resp.data_arrow.is_some(), "arrow 出口必须产出");
        t.elapsed().as_micros()
    };

    // 数据面自检：3 万行必须在场（防"两路径都在空表上跑"的假基准）
    {
        let cnt = e.storage.count("wpt").unwrap();
        assert!(cnt <= 10_000, "超 max_limit 守卫必降级: count={cnt}");
        assert_eq!(cnt, 9_999, "数据未落库——基准无效: count={cnt}");
    }
    // 预热各 3
    for _ in 0..3 {
        std::hint::black_box(run(&bare));
        std::hint::black_box(run(&forced_old));
    }
    let mut t_new = Vec::new();
    for _ in 0..30 {
        t_new.push(run(&bare));
    }
    let mut t_old = Vec::new();
    for _ in 0..30 {
        t_old.push(run(&forced_old));
    }
    let mn = median(t_new);
    let mo = median(t_old);
    println!(
        "P0 列式直通(1万行×4列,30轮中位): 直通={mn}µs 老路径={mo}µs 提速={:.1}x",
        mo as f64 / mn.max(1) as f64
    );
    // 两路径产物等价（解码行数一致）
    let r1 = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || e.execute(&bare),
    )
    .unwrap();
    let r2 = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || e.execute(&forced_old),
    )
    .unwrap();
    use base64::Engine;
    let d1 = base64::engine::general_purpose::STANDARD
        .decode(r1.data_arrow.unwrap())
        .unwrap();
    let d2 = base64::engine::general_purpose::STANDARD
        .decode(r2.data_arrow.unwrap())
        .unwrap();
    let c1 = arrow_ipc::reader::StreamReader::try_new(d1.as_slice(), None)
        .unwrap()
        .map(|b| b.unwrap().num_rows())
        .sum::<usize>();
    let c2 = arrow_ipc::reader::StreamReader::try_new(d2.as_slice(), None)
        .unwrap()
        .map(|b| b.unwrap().num_rows())
        .sum::<usize>();
    assert_eq!(c1, c2, "两路径解码行数必须一致");
}
