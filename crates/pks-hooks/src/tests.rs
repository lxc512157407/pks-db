use super::*;

use std::sync::Mutex;



/// 记录调用顺序的测试钩子。

struct TraceHook {

    name: &'static str,

    log: Arc<Mutex<Vec<String>>>,

}



impl PksHook for TraceHook {

    fn name(&self) -> &'static str {

        self.name

    }

    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {

        self.log

            .lock()

            .unwrap()

            .push(format!("{}:before_gate", self.name));

        GateAction::Continue

    }

    fn after_wal(&self, _ctx: &HookCtx) {

        self.log

            .lock()

            .unwrap()

            .push(format!("{}:after_wal", self.name));

    }

    fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {

        self.log

            .lock()

            .unwrap()

            .push(format!("{}:on_batch", self.name));

        Ok(())

    }

    fn after_node(&self, _ctx: &HookCtx, _result: &PksResult<()>) {

        self.log

            .lock()

            .unwrap()

            .push(format!("{}:after_node", self.name));

    }

}



struct DenyHook;

impl PksHook for DenyHook {

    fn name(&self) -> &'static str {

        "deny"

    }

    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {

        GateAction::ShortCircuit(Err(pks_common::error::PksError::PermissionDenied(

            "denied".into(),

        )))

    }

}



fn ctx() -> HookCtx {

    HookCtx::request(WalOpType::Insert, "t", 1)

}



#[test]

fn registry_executes_in_order() {

    let log = Arc::new(Mutex::new(Vec::new()));

    let reg = HookRegistry::new()

        .with(Arc::new(TraceHook {

            name: "a",

            log: log.clone(),

        }))

        .with(Arc::new(TraceHook {

            name: "b",

            log: log.clone(),

        }));

    let c = ctx();

    reg.run_before_gate(&c);

    reg.run_after_wal(&c);

    let _ = reg.run_on_batch(&[], AckLevel::LeaderOnly);

    reg.run_after_node(&c, &Ok(()));

    assert_eq!(

        log.lock().unwrap().as_slice(),

        &[

            "a:before_gate",

            "b:before_gate",

            "a:after_wal",

            "b:after_wal",

            "a:on_batch",

            "b:on_batch",

            "a:after_node",

            "b:after_node",

        ]

    );

}



#[test]

fn short_circuit_stops_before_gate() {

    let log = Arc::new(Mutex::new(Vec::new()));

    let reg = HookRegistry::new()

        .with(Arc::new(TraceHook {

            name: "a",

            log: log.clone(),

        }))

        .with(Arc::new(DenyHook))

        .with(Arc::new(TraceHook {

            name: "b",

            log: log.clone(),

        }));

    let r = reg.run_before_gate(&ctx());

    assert!(matches!(r, Some(Err(_))), "应短路返回拒绝");

    // a 执行了，b 没机会执行

    assert_eq!(log.lock().unwrap().as_slice(), &["a:before_gate"]);

}



#[test]

fn empty_registry_passes_gate() {

    let reg = HookRegistry::new();

    assert!(reg.run_before_gate(&ctx()).is_none(), "空 registry 应放行");

    assert!(reg.is_empty());

}



// ── 读路径三钩子（plan40 P0）──



/// on_query 拒绝的测试钩子。

struct QueryDenyHook;

impl PksHook for QueryDenyHook {

    fn name(&self) -> &'static str {

        "query_deny"

    }

    fn on_query(&self, _ctx: &QueryCtx) -> QueryAction {

        QueryAction::Deny(Err(pks_common::error::PksError::PermissionDenied(

            "query denied".into(),

        )))

    }

}



/// before_scan 拒绝的测试钩子。

struct ScanDenyHook;

impl PksHook for ScanDenyHook {

    fn name(&self) -> &'static str {

        "scan_deny"

    }

    fn before_scan(&self, _ctx: &QueryCtx) -> QueryAction {

        QueryAction::Deny(Err(pks_common::error::PksError::PermissionDenied(

            "scan denied".into(),

        )))

    }

}



/// on_result 改写行的测试钩子（脱敏语义：删除敏感列）。

struct MaskHook;

impl PksHook for MaskHook {

    fn name(&self) -> &'static str {

        "mask"

    }

    fn on_result(

        &self,

        _ctx: &QueryCtx,

        rows: &mut [std::collections::HashMap<String, serde_json::Value>],

    ) {

        for row in rows.iter_mut() {

            row.remove("secret");

        }

    }

}



fn qctx() -> QueryCtx {

    QueryCtx {

        statement: "SELECT * FROM t".into(),

        tables: vec!["t".into()],

        principal_id: None,

        column_source_map: None,

    }

}



#[test]

fn empty_registry_read_path_zero_cost() {

    // 空 registry：三个读路径方法都应 O(1) 放行（None / 不改行）

    let reg = HookRegistry::new();

    assert!(reg.run_on_query(&qctx()).is_none());

    assert!(reg.run_before_scan(&qctx()).is_none());

    let mut rows = vec![std::collections::HashMap::from([(

        "secret".to_string(),

        serde_json::json!("v"),

    )])];

    reg.run_on_result(&qctx(), &mut rows);

    assert_eq!(rows[0].len(), 1, "空 registry 不应改写结果集");

}



#[test]

fn on_query_deny_short_circuits() {

    let reg = HookRegistry::new().with(Arc::new(QueryDenyHook));

    let r = reg.run_on_query(&qctx());

    assert!(matches!(r, Some(Err(_))), "on_query 应短路返回拒绝");

}



#[test]

fn before_scan_deny_short_circuits() {

    let reg = HookRegistry::new().with(Arc::new(ScanDenyHook));

    let r = reg.run_before_scan(&qctx());

    assert!(matches!(r, Some(Err(_))), "before_scan 应短路返回拒绝");

}



#[test]

fn on_result_rewrites_rows() {

    let reg = HookRegistry::new().with(Arc::new(MaskHook));

    let mut rows = vec![

        std::collections::HashMap::from([

            ("id".to_string(), serde_json::json!(1)),

            ("secret".to_string(), serde_json::json!("s1")),

        ]),

        std::collections::HashMap::from([

            ("id".to_string(), serde_json::json!(2)),

            ("secret".to_string(), serde_json::json!("s2")),

        ]),

    ];

    reg.run_on_result(&qctx(), &mut rows);

    assert!(rows.iter().all(|r| !r.contains_key("secret")));

    assert!(rows.iter().all(|r| r.contains_key("id")));

}



// ── 批量闸门 before_gate_many ──



/// 只拒表 "deny_table" 的钩子。

struct TableDenyHook;

impl PksHook for TableDenyHook {

    fn name(&self) -> &'static str {

        "table_deny"

    }

    fn before_gate(&self, ctx: &HookCtx) -> GateAction {

        if ctx.table == "deny_table" {

            GateAction::ShortCircuit(Err(pks_common::error::PksError::PermissionDenied(

                "table denied".into(),

            )))

        } else {

            GateAction::Continue

        }

    }

}



fn entry(table: &str) -> WalEntry {

    WalEntry::new(

        pks_common::wal::WalLsn(1),

        pks_common::wal::TxnId(0),

        pks_common::wal::WalLsn(0),

        WalOpType::Insert,

        table.to_string(),

        1,

        Vec::new(),

    )

}



#[test]

fn before_gate_many_default_loops_single_gate() {

    // 未 override before_gate_many 时走默认实现=循环单条判定

    let reg = HookRegistry::new().with(Arc::new(TableDenyHook));



    // 全放行批次

    let batch_ok = vec![entry("t1"), entry("t2")];

    assert!(reg.run_before_gate_many(&batch_ok).is_none());



    // 含拒收表批次

    let batch_deny = vec![entry("t1"), entry("deny_table")];

    assert!(

        matches!(reg.run_before_gate_many(&batch_deny), Some(Err(_))),

        "批内任一拒收表应整批短路"

    );

}



#[test]

fn on_batch_error_aggregates() {

    struct FailBatchHook;

    impl PksHook for FailBatchHook {

        fn name(&self) -> &'static str {

            "fail_batch"

        }

        fn on_batch(&self, _entries: &[WalEntry], _ack: AckLevel) -> PksResult<()> {

            Err(pks_common::error::PksError::Internal("raft failed".into()))

        }

    }

    let reg = HookRegistry::new().with(Arc::new(FailBatchHook));

    assert!(

        reg.run_on_batch(&[], AckLevel::LeaderOnly).is_err(),

        "on_batch 失败应上抛"

    );

}



// ── Registry 元数据 ──



#[test]

fn registry_len_names_builder_chain() {

    let reg = HookRegistry::new()

        .with(Arc::new(TraceHook {

            name: "a",

            log: Arc::new(Mutex::new(Vec::new())),

        }))

        .with(Arc::new(DenyHook));

    assert_eq!(reg.len(), 2);

    assert!(!reg.is_empty());

    assert_eq!(reg.names(), vec!["a", "deny"]);

}



#[test]

fn registry_default_is_new() {

    let reg = HookRegistry::default();

    assert!(reg.is_empty());

    assert_eq!(reg.len(), 0);

}



// ── 枚举/上下文单元 ──



#[test]

fn access_result_as_str_all_variants() {

    assert_eq!(AccessResult::Attempt.as_str(), "attempt");

    assert_eq!(AccessResult::AuthFailed.as_str(), "auth_failed");

    assert_eq!(AccessResult::RateLimited.as_str(), "rate_limited");

    assert_eq!(AccessResult::Denied.as_str(), "denied");

    assert_eq!(AccessResult::Success.as_str(), "success");

}



#[test]

fn hook_ctx_request_fills_defaults() {

    let c = HookCtx::request(WalOpType::Insert, "orders", 42);

    assert_eq!(c.op_type, WalOpType::Insert);

    assert_eq!(c.table, "orders");

    assert_eq!(c.key, 42);

    assert!(c.values.is_none());

    assert!(c.lsn.is_none(), "请求层上下文无 LSN");

    assert!(c.is_leader.is_none());

    assert!(c.leader_addr.is_none());

}



#[test]

fn hook_ctx_from_entry_carries_lsn() {

    let e = entry("orders");

    let c = HookCtx::from_entry(&e);

    assert_eq!(c.op_type, WalOpType::Insert);

    assert_eq!(c.table, "orders");

    assert_eq!(c.key, e.key);

    assert_eq!(c.lsn, Some(e.lsn.0), "状态机层上下文应携带 LSN");

}



#[test]

fn raft_route_delegates_to_hooks() {

    // is_leader: 任一钩子说 Leader 即是；leader_addr: 取首个提供地址的

    struct FollowerHook;

    impl PksHook for FollowerHook {

        fn name(&self) -> &'static str {

            "follower"

        }

        fn is_leader(&self) -> bool {

            false

        }

    }

    let addr: SocketAddr = "10.0.0.1:7000".parse().unwrap();

    struct RouterHook {

        addr: SocketAddr,

    }

    impl PksHook for RouterHook {

        fn name(&self) -> &'static str {

            "router"

        }

        fn is_leader(&self) -> bool {

            true

        }

        fn leader_addr(&self) -> Option<SocketAddr> {

            Some(self.addr)

        }

    }



    let reg = HookRegistry::new()

        .with(Arc::new(FollowerHook))

        .with(Arc::new(RouterHook { addr }));

    assert!(reg.is_leader(), "任一钩子说 Leader 即是 Leader");

    assert_eq!(reg.leader_addr(), Some(addr));



    // 全空钩子：trait 默认 is_leader()=true、leader_addr()=None

    let reg2 = HookRegistry::new().with(Arc::new(FollowerHook));

    assert!(!reg2.is_leader());

    assert_eq!(reg2.leader_addr(), None);

}

