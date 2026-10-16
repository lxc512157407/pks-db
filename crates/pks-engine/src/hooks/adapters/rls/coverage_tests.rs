use super::*;

use crate::hooks::HookCtx;

use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};

use std::sync::atomic::{AtomicUsize, Ordering};



/// 固定 owner 表：key→owner 映射（lookup_many 批量契约）

struct FixedResolver {

    owners: std::collections::HashMap<i64, serde_json::Value>,

    many_calls: AtomicUsize,

}

impl FixedResolver {

    fn new(pairs: &[(i64, &str)]) -> Self {

        Self {

            owners: pairs

                .iter()

                .map(|(k, v)| (*k, serde_json::Value::String(v.to_string())))

                .collect(),

            many_calls: AtomicUsize::new(0),

        }

    }

}

impl RowOwnerResolver for FixedResolver {

    fn lookup(&self, _table: &str, key: i64) -> Option<serde_json::Value> {

        self.owners.get(&key).cloned()

    }

    fn lookup_many(

        &self,

        _table: &str,

        keys: &[i64],

    ) -> Option<Vec<Option<serde_json::Value>>> {

        self.many_calls.fetch_add(1, Ordering::Relaxed);

        Some(keys.iter().map(|k| self.owners.get(k).cloned()).collect())

    }

}



fn alice_ctx(op: WalOpType) -> HookCtx {

    let mut ctx = HookCtx::request(op, "t", 1);

    ctx.principal = Some(Arc::new(crate::auth::Principal::super_admin("alice")));

    ctx

}



fn entry_for(key: i64) -> WalEntry {

    WalEntry::new(

        WalLsn(1),

        TxnId(0),

        WalLsn(0),

        WalOpType::Update,

        "t".into(),

        key,

        vec![],

    )

}



/// AllowAll 策略 O(1) 放行（不经 resolver）

#[test]

fn rls_allow_all_short_circuits_continue() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::AllowAll),

    );

    assert!(matches!(hook.before_gate(&alice_ctx(WalOpType::Insert)), GateAction::Continue));

}



/// DenyAll 策略 O(1) 短路拒绝

#[test]

fn rls_deny_all_short_circuits_denied() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::DenyAll),

    );

    match hook.before_gate(&alice_ctx(WalOpType::Insert)) {

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

            assert!(msg.contains("entire table") || msg.contains("全表拒绝"));

        }

        other => panic!("DenyAll 应短路拒绝，got {other:?}"),

    }

}



/// 未认证请求：防御性短路（fail-closed）

#[test]

fn rls_unauthenticated_defensively_denied() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::AllowAll),

    );

    let ctx = HookCtx::request(WalOpType::Insert, "t", 1); // principal=None

    match hook.before_gate(&ctx) {

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(_))) => {}

        other => panic!("未认证应防御拒绝，got {other:?}"),

    }

}



/// 行级谓词 OwnerEqualsPredicate：本人 owner 放行、他人拒、缺 owner 拒

#[test]

fn rls_owner_equals_predicate_paths() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    // key=1 owner=alice=principal → 放行

    assert!(matches!(hook.before_gate(&alice_ctx(WalOpType::Update)), GateAction::Continue));

    // key=2 owner=bob ≠ alice → 短路拒

    let mut ctx2 = alice_ctx(WalOpType::Update);

    ctx2.key = 2;

    assert!(matches!(hook.before_gate(&ctx2), GateAction::ShortCircuit(Err(_))));

    // key=99 无 owner → 拒

    let mut ctx3 = alice_ctx(WalOpType::Update);

    ctx3.key = 99;

    assert!(matches!(hook.before_gate(&ctx3), GateAction::ShortCircuit(Err(_))));

}



/// before_gate_many 批量：batch IO 一次 + 同表同 op 全部本人 → 放行

#[test]

fn rls_batch_same_table_all_owned_continue() {

    let resolver = Arc::new(FixedResolver::new(&[(1, "alice"), (2, "alice")]));

    let hook = RlsHook::new(

        resolver.clone(),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    let entries = vec![entry_for(1), entry_for(2)];

    let ok = crate::auth::principal_context::scope_with_auth_sync(

        Some(crate::auth::Principal::super_admin("alice")),

        None,

        || matches!(hook.before_gate_many(&entries), GateAction::Continue),

    );

    assert!(ok, "批量全本人应放行（task-local principal）");

    assert_eq!(resolver.many_calls.load(Ordering::Relaxed), 1, "一次 batch IO");

}



/// before_gate_many 批量：任一行非本人 → 整批短路拒绝

#[test]

fn rls_batch_any_foreign_row_denies_batch() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    let entries = vec![entry_for(1), entry_for(2)];

    assert!(matches!(hook.before_gate_many(&entries), GateAction::ShortCircuit(Err(_))));

}



/// before_gate_many 空批 → Continue

#[test]

fn rls_batch_empty_continue() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    assert!(matches!(hook.before_gate_many(&[]), GateAction::Continue));

}



/// before_gate_many 异构批量防御：表名/操作类型不一致 → 拒绝

#[test]

fn rls_batch_heterogeneous_rejected() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::AllowAll),

    );

    let mut e2 = entry_for(2);

    e2.table = "other".into();

    let entries = vec![entry_for(1), e2];

    match hook.before_gate_many(&entries) {

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

            assert!(msg.contains("heterogeneous") || msg.contains("异构批量"));

        }

        other => panic!("异构批量应拒绝，got {other:?}"),

    }

}



/// CompiledPolicyCache：首查编译 + 稳态命中 + invalidate 后重编

#[test]

fn compiled_policy_cache_compile_hit_invalidate() {

    let compile_count = Arc::new(AtomicUsize::new(0));

    let cc = Arc::clone(&compile_count);

    let cache = CompiledPolicyCache::new(Arc::new(move |_pid, _table| {

        cc.fetch_add(1, Ordering::Relaxed);

        RlsPolicy::AllowAll

    }));

    let p1 = cache.get("alice", "t");

    let p2 = cache.get("alice", "t");

    assert_eq!(compile_count.load(Ordering::Relaxed), 1, "只编译一次");

    assert!(Arc::ptr_eq(&p1, &p2), "命中返回同一 Arc");

    cache.invalidate();

    let _ = cache.get("alice", "t");

    assert_eq!(compile_count.load(Ordering::Relaxed), 2, "失效后重编");

}



/// NoopRowOwnerResolver：lookup None / lookup_many 等长 None 列表

#[test]

fn noop_resolver_semantics() {

    let r = NoopRowOwnerResolver;

    assert!(r.lookup("t", 1).is_none());

    let many = r.lookup_many("t", &[1, 2, 3]).expect("Some");

    assert_eq!(many.len(), 3);

    assert!(many.iter().all(|o| o.is_none()));

}



// ── 批量深臂补测（plan41 §11.88）：谓词拒路径/行号定位/fail-open/未认证前置 ──



/// 批量谓词拒：任一行非本人 → 整批短路，文案定位到行号（第 2/2 行）。

/// 既有 rls_batch_any_foreign_row_denies_batch 无 task-local principal，

/// 实走"批量未认证拒"分支；本测显式挂 principal 驱动逐行判定路径。

#[test]

fn rls_batch_predicate_denies_foreign_row_with_position() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    let entries = vec![entry_for(1), entry_for(2)];

    crate::auth::principal_context::scope_with_auth_sync(

        Some(crate::auth::Principal::super_admin("alice")),

        None,

        || match hook.before_gate_many(&entries) {

            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

                assert!(msg.contains("RLS batch rejected") || msg.contains("RLS 批量拒绝"), "文案前缀缺失：{msg}");

                assert!(msg.contains("row 2/2") || msg.contains("第 2/2 行"), "行号定位缺失：{msg}");

            }

            other => panic!("谓词批量拒应短路，got {other:?}"),

        },

    );

}



/// resolver 不可用（lookup_many → None）→ 整批 fail-open 放行。

/// 产品语义钉死：fail-open 仅限 owner 解析不可用（119-121 行注释），

/// 非 owner 缺失——owner 缺失走谓词自然拒绝。

#[test]

fn rls_batch_resolver_unavailable_fails_open() {

    struct UnavailableResolver;

    impl RowOwnerResolver for UnavailableResolver {

        fn lookup(&self, _: &str, _: i64) -> Option<serde_json::Value> {

            None

        }

        fn lookup_many(

            &self,

            _: &str,

            _: &[i64],

        ) -> Option<Vec<Option<serde_json::Value>>> {

            None

        }

    }

    let hook = RlsHook::new(

        Arc::new(UnavailableResolver),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    let entries = vec![entry_for(1), entry_for(2)];

    crate::auth::principal_context::scope_with_auth_sync(

        Some(crate::auth::Principal::super_admin("alice")),

        None,

        || assert!(matches!(hook.before_gate_many(&entries), GateAction::Continue)),

    );

}



/// 异构批量按 op_type 判异构：同表不同操作同样拒绝（86 行分支）。

#[test]

fn rls_batch_heterogeneous_op_type_rejected() {

    let hook = RlsHook::new(

        Arc::new(FixedResolver::new(&[])),

        Arc::new(RlsPolicy::AllowAll),

    );

    let mut e2 = entry_for(2);

    e2.op_type = WalOpType::Insert; // 同表不同 op

    let entries = vec![entry_for(1), e2];

    match hook.before_gate_many(&entries) {

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

            assert!(msg.contains("heterogeneous") || msg.contains("异构批量"), "文案缺失：{msg}");

        }

        other => panic!("op_type 异构应拒绝，got {other:?}"),

    }

}



/// 批量未认证拒（109-113）发生在 owner 批量 IO **之前**——

/// resolver.lookup_many 零调用（防御性短路不产生 IO）。

#[test]

fn rls_batch_unauthenticated_denied_before_owner_io() {

    let resolver = Arc::new(FixedResolver::new(&[(1, "alice")]));

    let hook = RlsHook::new(

        resolver.clone(),

        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

    );

    let entries = vec![entry_for(1)];

    match hook.before_gate_many(&entries) {

        // 无 task-local principal（本测试不挂 scope）

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

            assert!(msg.contains("unauthenticated") || msg.contains("批量未认证"), "文案缺失：{msg}");

        }

        other => panic!("批量未认证应拒绝，got {other:?}"),

    }

    assert_eq!(

        resolver.many_calls.load(Ordering::Relaxed),

        0,

        "未认证拒必须在 owner 批量 IO 之前"

    );

}



// ── 归属闸门批量深臂补测 ─────────────────────────────────────────────



/// 三态直控 resolver：lookup_row 按预设返回（驱动归属闸门批量三态分支）。

struct TriStateDirect {

    rows: std::collections::HashMap<i64, RowOwnerLookup>,

}

impl RowOwnerResolver for TriStateDirect {

    fn lookup(&self, _: &str, k: i64) -> Option<serde_json::Value> {

        match self.rows.get(&k) {

            Some(RowOwnerLookup::Owner(v)) => Some(v.clone()),

            _ => None,

        }

    }

    fn lookup_many(

        &self,

        _: &str,

        keys: &[i64],

    ) -> Option<Vec<Option<serde_json::Value>>> {

        Some(keys.iter().map(|&k| self.lookup("", k)).collect())

    }

    fn lookup_row(&self, _: &str, k: i64) -> Option<RowOwnerLookup> {

        self.rows.get(&k).cloned()

    }

}



/// 归属闸门批量：空批放行 / 异构批量裸 DENY_OR_MISSING / 批量含孤儿行

/// 拒且定位"存量行无归属"（该分支既有测试仅单条驱动）。

#[test]

fn ownership_gate_batch_empty_heterogeneous_orphan_position() {

    let _g = crate::hooks::adapters::tests::owner_mode();

    let mut rows = std::collections::HashMap::new();

    rows.insert(

        1,

        RowOwnerLookup::Owner(serde_json::Value::String("t1:alice".into())),

    );

    rows.insert(2, RowOwnerLookup::NullOwner);

    let hook = OwnershipGateHook::new(

        Arc::new(TriStateDirect { rows }),

        // 表名与内联夹具 entry_for 的 "t" 对齐（probe 不命中 → Skip 假阴性）

        Arc::new(|t: &str| t == "t"),

    );



    // 空批 → Continue（不触决策，零成本）

    assert!(matches!(hook.before_gate_many(&[]), GateAction::Continue));



    // 异构批量 → 统一文案拒（防预言机，无行号）

    let mut e2 = entry_for(2);

    e2.table = "other".into();

    match hook.before_gate_many(&[entry_for(1), e2]) {

        GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

            assert_eq!(msg, crate::auth::DENY_OR_MISSING);

        }

        other => panic!("归属闸门异构批应拒绝，got {other:?}"),

    }



    // 批量 [本人行, 孤儿行] → 拒 + "存量行无归属" + 行号定位

    let entries = vec![entry_for(1), entry_for(2)];

    let alice = crate::auth::Principal {

        id: "alice".into(),

        kind: crate::auth::PrincipalKind::User,

        tenant_id: Some("t1".into()),

        roles: vec![],

        enabled: true,

    };

    crate::auth::principal_context::scope_with_auth_sync(Some(alice), None, || {

        match hook.before_gate_many(&entries) {

            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {

                assert!(msg.contains("no owner") || msg.contains("存量行无归属"), "孤儿行文案缺失：{msg}");

                assert!(msg.contains("row 2/2") || msg.contains("第 2/2 行"), "行号定位缺失：{msg}");

            }

            other => panic!("批量孤儿行应拒绝，got {other:?}"),

        }

    });

}



// ── 策略/谓词杂项深面 ────────────────────────────────────────────────



/// RlsPolicy 手写 Debug 三态标签（谓词态不泄露内部结构）+ Clone 语义

/// （谓词共享同一 Arc，标量态逐值复制）。

#[test]

fn rls_policy_debug_clone_tri_state() {

    assert_eq!(format!("{:?}", RlsPolicy::AllowAll), "AllowAll");

    assert_eq!(format!("{:?}", RlsPolicy::DenyAll), "DenyAll");

    assert_eq!(

        format!("{:?}", RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),

        "RowPredicate(<dyn>)"

    );

    let pred: Arc<dyn RowPredicate> = Arc::new(OwnerEqualsPredicate);

    let p = RlsPolicy::RowPredicate(Arc::clone(&pred));

    match (p.clone(), p) {

        (RlsPolicy::RowPredicate(a), RlsPolicy::RowPredicate(b)) => {

            assert!(Arc::ptr_eq(&a, &b), "Clone 应共享谓词 Arc");

        }

        _ => panic!("Clone 应保持 RowPredicate 形态"),

    }

    assert!(matches!(RlsPolicy::AllowAll.clone(), RlsPolicy::AllowAll));

    assert!(matches!(RlsPolicy::DenyAll.clone(), RlsPolicy::DenyAll));

}



/// trait 默认 lookup_row 委托 lookup 的两分支：Some → Owner /

/// None → Missing（NoopRowOwnerResolver 未 override，走默认实现）。

#[test]

fn default_lookup_row_delegates_lookup() {

    let fixed = FixedResolver::new(&[(7, "carol")]);

    assert_eq!(

        fixed.lookup_row("t", 7),

        Some(RowOwnerLookup::Owner(serde_json::Value::String(

            "carol".into()

        )))

    );

    assert_eq!(

        NoopRowOwnerResolver.lookup_row("t", 1),

        Some(RowOwnerLookup::Missing)

    );

}



/// CompiledPolicyCache 键隔离：不同 (principal, table) 各编各的策略；

/// 并发同键首查：多线程竞态下编译恰一次（double-check 分支正确性）。

#[test]

fn compiled_policy_cache_key_isolation_and_concurrent_compile_once() {

    let compile_count = Arc::new(AtomicUsize::new(0));

    let cc = Arc::clone(&compile_count);

    let cache = CompiledPolicyCache::new(Arc::new(move |_pid, table| {

        cc.fetch_add(1, Ordering::Relaxed);

        if table == "deny" {

            RlsPolicy::DenyAll

        } else {

            RlsPolicy::AllowAll

        }

    }));

    // 键隔离：三个不同键各自编译，策略互不串

    let _ = cache.get("alice", "t");

    let _ = cache.get("alice", "t2");

    assert!(matches!(

        cache.get("bob", "deny").as_ref(),

        RlsPolicy::DenyAll

    ));

    assert_eq!(compile_count.load(Ordering::Relaxed), 3);

    // 并发同键：8 线程 × 50 次同键 get → 编译总数恰 +1

    let before = compile_count.load(Ordering::Relaxed);

    let cache = Arc::new(cache);

    let handles: Vec<_> = (0..8)

        .map(|_| {

            let c = Arc::clone(&cache);

            std::thread::spawn(move || {

                for _ in 0..50 {

                    let _ = c.get("carol", "hot");

                }

            })

        })

        .collect();

    for h in handles {

        h.join().expect("线程应正常结束");

    }

    assert_eq!(

        compile_count.load(Ordering::Relaxed) - before,

        1,

        "并发同键编译恰一次"

    );

}



// ── StorageRowOwnerResolver 经真 get 路径的三态 ─────────────────────



/// 最小带状态后端：只为 get 服务（其余方法吃 trait 垫片，签名对齐

/// storage_trait.rs MinimalBackend 必实现集）；fail_get 开关模拟存储瞬态。

struct OwnerBackend {

    rows: std::collections::HashMap<(String, i64), Arc<crate::storage::pks_backend::Row>>,

    fail_get: bool,

}

impl crate::storage::pks_backend::StorageBackend for OwnerBackend {

    fn as_any(&self) -> &dyn std::any::Any {

        self

    }

    fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn create_table(

        &self,

        _entity: &crate::entity::EntityDef,

    ) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn drop_table(&self, _table: &str) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn insert_binary(

        &self,

        _table: &str,

        _key: i64,

        _values: &[crate::storage::pks_backend::CompactValue],

    ) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn get_raw(

        &self,

        _table: &str,

        _key: i64,

    ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {

        Ok(None)

    }

    fn get(

        &self,

        table: &str,

        key: i64,

    ) -> crate::error::PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {

        if self.fail_get {

            return Err(crate::error::PksError::InvalidOperation(

                "storage transient".into(),

            ));

        }

        Ok(self.rows.get(&(table.to_string(), key)).cloned())

    }

    fn update_binary(

        &self,

        _table: &str,

        _key: i64,

        _updates: &[crate::storage::pks_backend::CompactValue],

    ) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn update(

        &self,

        _table: &str,

        _key: i64,

        _values: std::collections::HashMap<String, serde_json::Value>,

    ) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn update_atomic(

        &self,

        _table: &str,

        _key: i64,

        _atomic: &std::collections::HashMap<String, serde_json::Value>,

    ) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn delete_binary(&self, _table: &str, _key: i64) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn scan(&self, _table: &str) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(vec![])

    }

    fn scan_raw(&self, _table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {

        Ok(vec![])

    }

    fn scan_projected(

        &self,

        _table: &str,

        _fields: &[String],

    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(vec![])

    }

    fn scan_filtered(

        &self,

        _table: &str,

        _filters: &std::collections::HashMap<String, serde_json::Value>,

    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(vec![])

    }

    fn scan_range(

        &self,

        _table: &str,

        _start: i64,

        _end: i64,

    ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(vec![])

    }

    fn count(&self, _table: &str) -> crate::error::PksResult<u64> {

        Ok(0)

    }

    fn flush(&self) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn begin(

        &self,

        _txn_id: &str,

    ) -> crate::error::PksResult<pks_common::transaction::Transaction> {

        Ok(pks_common::transaction::Transaction {

            txn_id: _txn_id.to_string(),

            status: pks_common::transaction::TransactionStatus::Active,

            snapshot: Default::default(),

            begin_ts: 0,

            commit_ts: None,

            // plan61 P1.1 加字段时未同步本 mock，补默认 RR
            isolation_level: Default::default(),

        })

    }

    fn commit(&self, _txn_id: &str) -> crate::error::PksResult<()> {

        Ok(())

    }

    fn rollback(&self, _txn_id: &str) -> crate::error::PksResult<()> {

        Ok(())

    }

}



/// lookup_row 经 storage.get 的返回形态：命中 → Some(Owner)；

/// 未命中 / 存储瞬态 Err → 均收敛 None（`.ok().flatten()` 抹平——

/// judge 的 `None | Missing` 同属放行等价类，闸门不放大存储故障）。

/// 连带 lookup / lookup_many 委托形态。

#[test]

fn storage_resolver_lookup_row_three_states_via_backend() {

    use crate::storage::pks_backend::types::SmallStr;

    use crate::storage::pks_backend::{CompactValue, Row};



    let fields: Arc<Vec<String>> =

        Arc::new(vec!["id".into(), crate::auth::OWNER_FIELD.into()]);

    let owned = Row::with_shared_fields(

        1,

        Arc::clone(&fields),

        vec![

            CompactValue::I64(1),

            CompactValue::SmallStr(SmallStr::new("t1:alice").unwrap()),

        ]

        .into(),

    );

    let mut rows = std::collections::HashMap::new();

    rows.insert(("t".to_string(), 1), Arc::new(owned));

    let backend = Arc::new(OwnerBackend {

        rows,

        fail_get: false,

    });

    let resolver = StorageRowOwnerResolver::new(backend);



    // 命中 → Owner（owner_of_row 提取归属值）

    assert_eq!(

        resolver.lookup_row("t", 1),

        Some(RowOwnerLookup::Owner(serde_json::Value::String(

            "t1:alice".into()

        )))

    );

    // 未命中 → None（judge 的 None|Missing 等价类：Update/Delete no-op 放行）

    assert_eq!(resolver.lookup_row("t", 9), None);

    // lookup 委托：Owner 提取 / Missing → None

    assert_eq!(

        resolver.lookup("t", 1),

        Some(serde_json::Value::String("t1:alice".into()))

    );

    assert_eq!(resolver.lookup("t", 9), None);

    // lookup_many 批量映射（O(批) 点查契约）

    let many = resolver.lookup_many("t", &[1, 9]).expect("Some");

    assert_eq!(many.len(), 2);

    assert!(many[0].is_some());

    assert!(many[1].is_none());



    // 存储瞬态错误 → None 收敛（与 Missing 同等价类，不放大为集群不可写）

    let fail_resolver = StorageRowOwnerResolver::new(Arc::new(OwnerBackend {

        rows: std::collections::HashMap::new(),

        fail_get: true,

    }));

    assert_eq!(fail_resolver.lookup_row("t", 1), None);

}

