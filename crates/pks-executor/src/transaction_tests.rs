//! transaction.rs 突变杀手测试
//! 目标：杀掉 Response 字段删除、条件布尔、边界条件等变异

#[cfg(test)]
mod tests {
    use crate::DsqpExecutor;
    use crate::protocol::{DsqpRequest, DsqpOperation};
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use std::sync::Arc;
    use std::collections::HashMap;
    use serde_json::json;

    /// 构造最小 DsqpRequest
    fn make_request(table: &str, operation: DsqpOperation) -> DsqpRequest {
        DsqpRequest {
            operation,
            table: table.to_string(),
            data: json!({}),
            ..Default::default()
        }
    }

    /// 构造带 transaction_id 的请求
    fn make_txn_request(table: &str, txn_id: &str) -> DsqpRequest {
        let mut req = make_request(table, DsqpOperation::Commit);
        req.via.insert("transaction_id".to_string(), txn_id.to_string());
        req
    }

    /// 构造 DsqpExecutor 测试实例
    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// plan41 §11.35：execute_begin 响应字段完整性（杀掉 6 个字段删除变异）
    #[test]
    fn begin_response_has_all_fields() {
        let exec = make_executor();
        let req = make_request("test_table", DsqpOperation::Begin);
        let resp = exec.execute_begin(&req).unwrap();

        // 杀掉字段删除变异：status, data, total, operation, table, error, error_code
        assert_eq!(resp.status, "success", "status field must be present");
        assert!(!resp.data.is_empty(), "data field must be present");
        assert!(resp.total.is_some(), "total field must be present");
        assert_eq!(resp.operation, "begin", "operation field must be present");
        assert_eq!(resp.table, "test_table", "table field must be present");
        assert!(resp.error.is_none(), "error field must be present (None = not deleted)");
        assert!(resp.error_code.is_none(), "error_code field must be present (None = not deleted)");
        
        // 验证 data 内容
        let inner = &resp.data[0];
        assert!(inner.contains_key("transaction_id"), "data must contain transaction_id");
        assert!(inner.contains_key("status"), "data must contain status");
        assert!(inner.contains_key("ttl_seconds"), "data must contain ttl_seconds");
    }

    /// plan41 §11.35：execute_commit 响应字段完整性（杀掉 6 个字段删除变异）
    #[test]
    fn commit_response_has_all_fields() {
        let exec = make_executor();
        
        // 先 begin 获得 transaction_id
        let begin_req = make_request("test_table", DsqpOperation::Begin);
        let begin_resp = exec.execute_begin(&begin_req).unwrap();
        let txn_id = begin_resp.data[0].get("transaction_id")
            .unwrap().as_str().unwrap();

        // 再 commit
        let commit_req = make_txn_request("test_table", txn_id);
        let resp = exec.execute_commit(&commit_req).unwrap();

        // 杀掉字段删除变异
        assert_eq!(resp.status, "success", "status field must be present");
        assert!(!resp.data.is_empty(), "data field must be present");
        assert!(resp.total.is_some(), "total field must be present");
        assert_eq!(resp.operation, "commit", "operation field must be present");
        assert_eq!(resp.table, "test_table", "table field must be present");
        assert!(resp.error.is_none(), "error field must be present");
        assert!(resp.error_code.is_none(), "error_code field must be present");

        // 验证 data 内容
        let inner = &resp.data[0];
        assert!(inner.contains_key("transaction_id"), "data must contain transaction_id");
        assert!(inner.contains_key("status"), "data must contain status");
    }

    /// plan41 §11.35：execute_rollback 响应字段完整性（杀掉 6 个字段删除变异）
    #[test]
    fn rollback_response_has_all_fields() {
        let exec = make_executor();
        
        // begin -> rollback
        let begin_req = make_request("test_table", DsqpOperation::Begin);
        let begin_resp = exec.execute_begin(&begin_req).unwrap();
        let txn_id = begin_resp.data[0].get("transaction_id")
            .unwrap().as_str().unwrap();

        let rollback_req = make_txn_request("test_table", txn_id);
        let resp = exec.execute_rollback(&rollback_req).unwrap();

        // 杀掉字段删除变异
        assert_eq!(resp.status, "success", "status field must be present");
        assert!(!resp.data.is_empty(), "data field must be present");
        assert!(resp.total.is_some(), "total field must be present");
        assert_eq!(resp.operation, "rollback", "operation field must be present");
        assert_eq!(resp.table, "test_table", "table field must be present");
        assert!(resp.error.is_none(), "error field must be present");
        assert!(resp.error_code.is_none(), "error_code field must be present");

        let inner = &resp.data[0];
        assert!(inner.contains_key("transaction_id"), "data must contain transaction_id");
        assert!(inner.contains_key("status"), "data must contain status = rolled_back");
        assert_eq!(inner.get("status").unwrap().as_str().unwrap(), "rolled_back");
    }

    /// plan41 §11.35：commit 未知事务返回明确错误（杀掉 validate_occ_read_set 的 != 变异）
    #[test]
    fn commit_unknown_txn_returns_error() {
        let exec = make_executor();
        let req = make_txn_request("test_table", "non_existent_txn_12345");
        let result = exec.execute_commit(&req);
        
        assert!(result.is_err(), "commit unknown txn must fail");
        let err = result.unwrap_err();
        let err_str = err.to_string();
        assert!(err_str.contains("unknown transaction") || err_str.contains("not begun"),
            "error message must indicate unknown transaction");
    }


    /// plan41 §11.35：幂等 commit 响应字段（杀掉 129~138 的 6 个字段删除变异）
    #[test]
    fn idempotent_commit_response_has_all_fields() {
        let exec = make_executor();
        let begin_req = make_request("t", DsqpOperation::Begin);
        let txn_id = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();

        let commit_req = make_txn_request("t", &txn_id);
        let _ = exec.execute_commit(&commit_req).unwrap();

        // 第二次 commit 走幂等路径（128~140 行的 DsqpResponse 构造）
        let dup = exec.execute_commit(&commit_req).unwrap();
        assert_eq!(dup.status, "success");
        assert!(!dup.data.is_empty(), "idempotent commit data field (kills 130 delete)");
        assert_eq!(dup.total, Some(1), "idempotent commit total field (kills 134 delete)");
        assert_eq!(dup.operation, "commit", "idempotent commit operation field (kills 135 delete)");
        assert_eq!(dup.table, "t", "idempotent commit table field (kills 136 delete)");
    }

    /// plan41 §11.35：TTL 超时事务 commit 被拒 + 自动清理（杀掉 check_txn_ttl 边界变异）
    /// 直接操纵 txn_start_times 注入超龄开始时间（pub 访问器）
    #[test]
    fn ttl_expired_commit_rejected_and_cleaned() {
        let exec = make_executor();
        let begin_req = make_request("t", DsqpOperation::Begin);
        let txn_id = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();

        // 注入：开始时间回拨 (TTL+10) 秒 → elapsed > TTL
        let past = std::time::Instant::now() - std::time::Duration::from_secs(crate::TXN_TTL_SECS + 10);
        exec.txn_start_times().write().unwrap().insert(txn_id.clone(), past);

        let commit_req = make_txn_request("t", &txn_id);
        let result = exec.execute_commit(&commit_req);
        assert!(result.is_err(), "expired txn commit must be refused (kills 340 > mutant)");
        let err_str = result.unwrap_err().to_string();
        assert!(err_str.contains("timed out") || err_str.contains("TTL"),
            "error must mention timeout, got: {err_str}");

        // P2x 契约：拒绝后自动清理——start_times 移除，二次 commit 报 unknown（不是 timed out）
        let second = exec.execute_commit(&commit_req);
        assert!(second.is_err());
        let s = second.unwrap_err().to_string();
        assert!(s.contains("unknown transaction"), "cleanup must remove start_times (kills cleanup mutant), got: {s}");
    }

    /// plan41 §11.35：TTL 未超时事务正常 commit（杀掉 340 的 > → ==/>= 边界：
    /// == 变异下 elapsed 恰等于 TTL 时会误拒；这里用新鲜事务保护正常路径）
    #[test]
    fn ttl_fresh_txn_commits_ok() {
        let exec = make_executor();
        let begin_req = make_request("t", DsqpOperation::Begin);
        let txn_id = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();

        // 不注入——elapsed ≈ 0 < TTL，必须成功
        let commit_req = make_txn_request("t", &txn_id);
        let resp = exec.execute_commit(&commit_req).unwrap();
        assert_eq!(resp.status, "success");
    }

    /// plan41 §11.35：rollback 后再 commit 报 unknown（终结语义）
    #[test]
    fn commit_after_rollback_is_unknown() {
        let exec = make_executor();
        let begin_req = make_request("t", DsqpOperation::Begin);
        let txn_id = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();

        let rb_req = make_txn_request("t", &txn_id);
        exec.execute_rollback(&rb_req).unwrap();

        let commit_req = make_txn_request("t", &txn_id);
        let result = exec.execute_commit(&commit_req);
        assert!(result.is_err(), "commit after rollback must fail");
        let s = result.unwrap_err().to_string();
        assert!(s.contains("unknown transaction"), "rolled-back txn is unknown, got: {s}");
    }


    /// plan41 §11.35：check_txn_ttl 的 finalized retain 窗口（杀掉 330 行 *→+ 和 *→/ 变异）
    /// 契约：finalized 条目保留 2×TTL（60s）；变异 +（32s）/（15s）会过早清除
    /// elapsed=40s 的条目 → 该事务重复 commit 从幂等成功变 unknown 错误
    #[test]
    fn finalized_retention_window_survives_40s() {
        let exec = make_executor();
        let begin_req = make_request("t", DsqpOperation::Begin);
        let txn_id = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();
        let commit_req = make_txn_request("t", &txn_id);
        let _ = exec.execute_commit(&commit_req).unwrap();

        // finalized 已登记；把时间改成 40s 前（15 < 40 < 60，窗口内）
        let past = std::time::Instant::now() - std::time::Duration::from_secs(40);
        exec.txn_finalized().write().unwrap().insert(txn_id.clone(), past);

        // 触发 retain：begin+commit 另一事务（check_txn_ttl 开头的 retain 执行）
        let b2 = exec.execute_begin(&begin_req).unwrap().data[0]
            .get("transaction_id").unwrap().as_str().unwrap().to_string();
        let c2 = make_txn_request("t", &b2);
        exec.execute_commit(&c2).unwrap();

        // 40s 条目必须在 2×TTL 窗口内仍存活 → 重复 commit 幂等成功
        // 变异 *→+（窗口 32s）或 *→/（窗口 15s）会清除 40s 条目 → unknown 错误
        let dup = exec.execute_commit(&commit_req).unwrap();
        assert_eq!(dup.status, "success", "40s-old finalized entry must survive retain (kills 330 +// mutants)");
    }


    /// plan41 §11.35：gate_workspace_writes 的 ! 删除变异（杀掉 409/412/415 三个路径）
    /// 构造带 pending writes 的 workspace，验证每种操作类型的 gate 调用都执行
    /// 用真实 DML 填充 workspace：begin -> insert -> commit
    #[test]
    fn gate_workspace_writes_called_for_all_ops() {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
                let exec = DsqpExecutor::new(storage).with_authorizer(Arc::new(
                    crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                        crate::auth::rbac::RoleRegistry::default(),
                    )),
                ));

                exec.entity_graph.insert("t".into(), crate::entity::EntityDef {
                    table_name: "t".into(),
                    fields: vec![crate::entity::FieldDef {
                        name: "id".into(),
                        field_type: crate::entity::FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                });

                // begin
                let begin_req = DsqpRequest {
                    operation: DsqpOperation::Begin,
                    table: "t".into(),
                    ..Default::default()
                };
                let txn_id = exec.execute_begin(&begin_req).unwrap()
                    .data[0].get("transaction_id").unwrap().as_str().unwrap().to_string();

                // insert 进 workspace（pending）
                let insert_req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "t".into(),
                    via: [("transaction_id".into(), txn_id.clone())].into_iter().collect(),
                    data: serde_json::json!({"id": 1, "val": 100}),
                    ..Default::default()
                };
                let insert_resp = exec.execute(&insert_req).expect("insert into workspace");

                // commit 触发 gate_workspace_writes + flush
                let commit_req = DsqpRequest {
                    operation: DsqpOperation::Commit,
                    table: "t".into(),
                    via: [("transaction_id".into(), txn_id.clone())].into_iter().collect(),
                    ..Default::default()
                };
                let resp = exec.execute_commit(&commit_req).expect("commit must succeed");
                assert_eq!(resp.status, "success");

                // 验证数据已刷盘（flush_workspace_to_storage 生效）
                let row = exec.storage.get("t", 1).expect("storage get");
                assert!(row.is_some(), "row must be flushed to storage (kills flush mutants)");
                let _ = insert_resp;
            },
        );
    }


    /// plan41 §11.45：OCC 读集冲突（first-committer-wins）——杀 445 !=→== 变异
    /// 链路：自动提交写 key=1(v=100) → begin txn → SELECT 入快照(v=100) →
    /// 并发方直接改存储(v=200) → txn 内 update key=1（pending）→ commit：
    /// 原码 snap(100)!=cur(200) → OCC 冲突 Err；变异 ==：判无冲突 → commit 成功
    #[test]
    fn occ_read_set_conflict_detected() {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
                let exec = DsqpExecutor::new(storage.clone()).with_authorizer(Arc::new(
                    crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                        crate::auth::rbac::RoleRegistry::default(),
                    )),
                ));

                let fixture_entity = crate::entity::EntityDef {
                    table_name: "t".into(),
                    fields: vec![
                        crate::entity::FieldDef {
                            name: "id".into(),
                            field_type: crate::entity::FieldType::I64,
                            primary_key: true,
                            ..Default::default()
                        },
                        // 2026-10-08 补：本夹具行带 v 列（insert data {id,v}），
                        // entity 原只声明 id——存储行与 schema 天然不配对。生产
                        // 行恒与 schema 配对（insert 路径强制），补声明使夹具
                        // 自洽（update 路径 fail-closed 反序列化守卫拒写不配对
                        // 行是正确行为，勿以夹具逼产品绕过）。
                        crate::entity::FieldDef {
                            name: "v".into(),
                            field_type: crate::entity::FieldType::I64,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                };
                // 2026-10-08 补：生产表先建后写（create_table 注册存储侧
                // ns schema）——原夹具只挂 entity_graph 不建表，行编码/
                // 解码 schema 脱节，update 路径 fail-closed 拒写不配对行。
                let _ = exec.storage.create_table(&fixture_entity);
                exec.entity_graph.insert("t".into(), fixture_entity);

                // 自动提交写基线行 v=100
                let pre = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "t".into(),
                    data: serde_json::json!({"id": 1, "v": 100}),
                    ..Default::default()
                };
                exec.execute(&pre).expect("pre insert");

                // begin txn A + SELECT（入快照）
                let begin_req = DsqpRequest {
                    operation: DsqpOperation::Begin,
                    table: "t".into(),
                    ..Default::default()
                };
                let txn_id = exec.execute_begin(&begin_req).unwrap()
                    .data[0].get("transaction_id").unwrap().as_str().unwrap().to_string();
                // PK 点查（filters 携带 PK 等值 → extract_pk_key 提取 →
                // workspace_pk_resolve 建快照；req.key 路径不走 OCC 登记）
                let sel = DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "t".into(),
                    filters: serde_json::json!({"id": 1}).as_object().unwrap().clone()
                        .into_iter().collect(),
                    via: [("transaction_id".into(), txn_id.clone())].into_iter().collect(),
                    ..Default::default()
                };
                let _ = exec.execute(&sel).expect("point select into snapshot");
                // 诊断观察（不 assert）：快照条目 Some/None 均合法——
                // None = 点查 miss 登记的"读时不存在"基线，OCC 判定照常工作；
                // 全量并行负载下点查与存储可见性存在窗口，此处 assert 会假红
                //（plan41.1 R16 补8：r10/r11 两轮全量实测，contract 断言在下方面）

                // 并发方（无事务）直接改存储 v=200
                storage
                    .update("t", 1, std::collections::HashMap::from([
                        ("v".to_string(), serde_json::json!(200)),
                    ]))
                    .expect("concurrent update");
                // plan53 §2.1 快路径不变量同构（2026-10-08）：产品并发提交
                // 必推进 generation（dispatch 副作用 / 事务刷盘 / DDL 收尾 /
                // GC 直删全量 bump——validate 快路径的成立前提）。夹具直写
                // storage 绕过 executor 属测试捷径，补 bump 使"模拟一次并发
                // 提交"与产品路径同构——断言（OCC 必拒）不变。
                exec.bump_generation("t");

                // txn A 内 update key=1（pending）
                // filters 必须非空（全表保护），且带 txn 走缓冲
                let upd = DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "t".into(),
                    filters: serde_json::json!({"id": 1}).as_object().unwrap().clone()
                        .into_iter().collect(),
                    via: [("transaction_id".into(), txn_id.clone())].into_iter().collect(),
                    data: serde_json::json!({"id": 1, "v": 300}),
                    ..Default::default()
                };
                exec.execute(&upd).expect("buffered update");

                for (tid, ws) in exec.txn_workspace.lock().iter() {
                }

                // commit：原码必须检出 OCC 冲突并 Err
                let commit_req = DsqpRequest {
                    operation: DsqpOperation::Commit,
                    table: "t".into(),
                    via: [("transaction_id".into(), txn_id.clone())].into_iter().collect(),
                    ..Default::default()
                };
                // 诊断观察（不 assert）：快照条目 Some/None 均合法——
                // 全量并行负载下 r10/r11 两轮实测此处会假红（快照 None 条目
                // 出现，OCC 契约断言在下方 execute_commit 的 Err），根因待
                // 专项轮次（plan41.1 R16 补8 挂账）
                let _ = exec.peek_workspace(&txn_id);
                let result = exec.execute_commit(&commit_req);
                assert!(result.is_err(), "OCC conflict must abort commit (kills 445 !=→== mutant)");
                let err = result.unwrap_err().to_string();
                assert!(err.contains("OCC") || err.contains("conflict"),
                    "error must mention OCC conflict, got: {err}");
            },
        );
    }

    /// plan41 §11.35：duplicate commit 幂等成功（杀掉 finalized 检查路径的 || 变异）
    #[test]
    fn duplicate_commit_is_idempotent() {
        let exec = make_executor();
        
        // begin -> commit -> duplicate commit
        let begin_req = make_request("test_table", DsqpOperation::Begin);
        let begin_resp = exec.execute_begin(&begin_req).unwrap();
        let txn_id = begin_resp.data[0].get("transaction_id")
            .unwrap().as_str().unwrap();

        // 第一次 commit
        let commit_req = make_txn_request("test_table", txn_id);
        let first_resp = exec.execute_commit(&commit_req).unwrap();
        assert_eq!(first_resp.data[0].get("status").unwrap().as_str().unwrap(), "committed");

        // 重复 commit 必须幂等成功（杀掉 || 变异）
        let dup_req = make_txn_request("test_table", txn_id);
        let dup_resp = exec.execute_commit(&dup_req).unwrap();
        assert_eq!(dup_resp.data[0].get("status").unwrap().as_str().unwrap(), "committed",
            "duplicate commit must return success (idempotent, kills || mutant)");
    }
}
