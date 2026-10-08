# 归属章 RLS 深度设计（Ownership-Native Security v2）

> 本文是 [`docs/features/ownership-rls.md`](../features/ownership-rls.md) 的设计依据文档，面向贡献者与安全审计者。
> 实现随 205cbc9a 入库；红队修订版 v2 方案驱动，全部攻击向量有测试反证。

## 1. 思想来源与取舍

| 来源 | 借了什么 | 没借什么（为什么） |
|------|---------|------------------|
| PostgreSQL default-deny RLS | 默认拒绝、豁免显式 | 策略语言（v1 不需要——owner 等值覆盖最大头） |
| Firestore "rules are not filters" | 走私不可表达（strip-then-inject） | "可能越权的查询整个拒绝"——我们注入等值继续查，可用性更好 |
| Supabase / initplan + SESSION_CONTEXT | principal 查询级一次求值、只读 | 客户端直连绕过面（我们两条查询路径同闸） |
| USENIX Sec'26（filter at plan/storage time） | 过滤在计划期与存储层，非结果后滤 | — |
| Cedar 三段决策 | deny > allow > 默认拒绝；错误=fail-closed | 独立策略语言（复用 DSQP filter DSL，见 §7） |
| DynamoDB LeadingKeys + HONEYBEE | 归属与存储聚类对齐 | 向量按角色分区（v2） |
| 2026 LLM 权限基准 | agent=普通 principal，零 AI 豁免 | — |

**核心设计立场**：安全是出厂状态，不是用户的配置成就。传统 RLS 的最大事故源是"忘了写 policy"——我们把归属做成隐式（有列即过滤、写入即盖章），把"忘记配置"这个状态从系统里消灭掉。

## 2. 数据模型

### 2.1 `_pks_owner` 系统列

- `String`、`nullable`、**hidden**（不回显——hidden 是 schema 属性，超管也看不到）、**zone_map**（PAX 块级 min/max 剪枝，归属过滤与存储聚类对齐）、**尾追加**（bitcask V3 列序绑定：只加尾列，旧行短行自动 Null——这是不需要 ALTER 就能加列的存储基础）。
- 建表注入点：`engine/mod.rs` create_table（`_pks_uid` 先例旁）。Raft 经 CreateTable entry 天然复制到 Follower。
- 豁免：内部表（`__` 前缀）与空 entity 不注入。
- 客户端**显式声明**的 `_pks_owner` 列一律归一化为系统定义（类型/zone_map/hidden/nullable 不受客户端控制）——I64 列会让等值失配、hidden=false 会回显、not-null 违反 V3 短行语义。这是 protocol 层 B9 拒绝之外的兜底。

### 2.2 归属值

`"{tenant_id}:{principal_id}"`，tenant None 用 `_`。单一构造点 `owner_value(principal)`。**字节精确比较**（`eq_json`，无归一化）——"Alice"/"ALICE"/"alice_"/"t1:alice:"/":alice"/"t1:alice " 全部不匹配（B10 测试钉死）。复合格式消除跨租户同 id 碰撞。

### 2.3 身份组（P1a，读侧等价类）

一个用户身份的多个 agent 要互通（小王的 agent-1 写的数据，小王本人与 agent-2 都该能读写——都是小王的数据）。实现是**读侧组判定**，不动数据模型：

- `_pks_owner` 仍是单值 = 创建者（B7 不变量不动）；判定从 `owner == me` 扩为 `owner ∈ owners_of(me)`，用现有 FilterOp `$in` 表达（`{"_pks_owner": {"$in": [...]}}`）。
- 组 = **同一用户身份的整个等价类** `{user} ∪ {名下全部 agent}`（`crates/pks-auth/src/identity_group/` 双索引 DashMap：正向 agent→user + 反向 user→agents——兄弟互通与用户看全部 agent 都要反向查询，单正向不够，这是首版实现的实测坑）。一层即止：user 再被 link 不递归解析（环/长链防御）。
- **信任模型**：映射存系统表 `__pks_identity_links`（超管 DML：`db.link_identity/unlink_identity`），启动 clear+load 权威重载进内存注册表。agent→user 映射不信客户端（对齐 sm9_auth"客户端 roles 不可信"先例）——agent 不能自证归属，否则自称"我是 alice 的"即可读光 alice 数据。
- **系统表引导路径**：storage 层 `create_table` 用 `validate_table_name_system`（SYSTEM_TABLES 精确白名单放行，仿冒 `__fake` 仍拒）——用户面 `validate_table_name` 的 B9 前缀拒绝会让审计表/映射表的内部 ensure 全部失败（这是 P1a 实测挖出的 pax 默认引擎下的既有断链，已一并修复）。
- 写语义（定案）：**读写全互通**。组内互相 UPDATE/DELETE，归属保持原创建者（归属列=出身，操作者看审计——"写和更新不是同一个 agent 恰恰是特性"：责任链分离）；组内 key 碰撞 → Duplicate（同组=同用户=自己的数据，无预言机面），跨组 DENY_OR_MISSING 不变。
- 回滚 = 删映射条目（数据零改动）；存量 agent 行建立映射后回溯生效；无映射主体 = 单元素组 = v1 语义逐字不变（回归锚 `unlinked_agent_is_singleton`）。
- 代价（诚实记录）：组内一个 agent 被攻陷可写坏全组行——与"共享账号"同源的风险，映射要最小化；审计追责链已闭环（extend 记 `on_behalf_of`，见 §6）。

## 3. 写侧：strip-then-stamp + 闸门

### 3.1 盖章（strip 然后 stamp）

```
INSERT 数据 / UPDATE 数据 / 任何 filters
        │
        ▼  strip_owner_references / strip_owner_from_update（递归）
剥离所有客户端 _pks_owner 引用（含 $or/$and/$not/$in 嵌套）
        │
        ▼  stamp_insert_row（超管显式指定除外 → 代写保留原主人）
写入行盖 owner_value(当前主体)
```

接入点：executor/insert.rs、state.rs buffer_insert/buffer_update、remote_backend.rs 入口、columnar_write.rs、pks_provider insert_into。**盖章一律在 run_before_gate 之前**（钩子拿到的是副本）。

### 3.2 闸门（OwnershipGateHook，WAL 前）

`crates/pks-engine/src/hooks/adapters/rls/`（`OwnershipGateHook`），挂 before_gate，钩子链第 2 位（权限→**归属**→新鲜度→审计→访问记录）。

按 op 区分 owner 来源（红队修正 D1）：

| op | owner 判定依据 |
|----|--------------|
| Insert | 新行盖章值（WalEntry 数据内按 schema 尾列取）+ **key 碰撞校验**（现有行 owner≠主体 → 拒） |
| Update / Delete / Replace | resolver 查现有行（`StorageRowOwnerResolver`，key_index 批量点查） |

批量语义：`before_gate_many` 整批判（混入任何他人行 → 整批 ShortCircuit，错误带"第 N/M 行"定位）。

孤儿行（owner=NULL，迁移期存量）：任何人不可见不可写，**仅超管**可触碰（迁移整理场景）。

### 3.3 关键语义修复（攻击测试战果）

这轮 B1-B10 攻击矩阵挖出的三个**真生产 bug**，全部有回归测试：

1. 🔴 **结果缓存跨用户中毒**：fingerprint=(op,table,filters,fields) 无主体维度 → 行级过滤生效后不同主体的查询结果集不同，却共享缓存 key（超管命中普通用户的缓存）。修：`fingerprint_for_subject()` + `cache_subject()`（off→`"_"` 共享 / 过滤档→`"{tenant}:{id}"` / 超管→`"_admin"`）。教训：**任何缓存层上线时必须问"键里缺哪个安全维度"**。
2. **DELETE guard 误杀**：`delete without filters is not allowed` 守卫未豁免系统注入的 owner 条件 → 归属过滤后的无 WHERE 删除被拒。修：注入的 `_pks_owner` 条件不算"客户端未提供 filters"。
3. **B8 存在性预言机**：key 碰撞时他人行返回 `Duplicate ValidationError` → 泄露"这个 key 存在"。修：ensure_pk_unique 对 owner≠主体返回 `PermissionDenied("无权限或目标不存在")`；本人行保持 Duplicate（提示性错误）。**行级拒绝与非存在统一文案**是防预言机的通用原则。

## 4. 读侧：单点注入

决策函数 `owner_read_decision(table, has_col, principal)`（owner_stamp.rs:194）——一个纯函数承载全部三档语义：

| 条件 | 决策 |
|------|------|
| off 档 / 内部表 | Skip |
| 超管 | Skip（豁免，审计可查） |
| 无归属列 | strict → DenyAll；owner → Skip（存量放行，linter 告警） |
| 有归属列 + 无 principal | **DenyAll（fail-closed）** |
| 有归属列 + 有 principal | Inject(owners_of(principal))——单主体时即等值，有身份组映射时为 `$in` 数组 |

注入点（两条查询路径同闸）：

- **DSQP 路径**：`executor/utils.rs` extract_table_filters 处 strip-then-inject。覆盖 Select/复合/Join/Aggregate/PITR/PK 短路/GSI。
- **DataFusion SQL 路径**：pks_provider scan() 顶部取 principal → owner 等值并入 scan_filtered 下推；insert/delete/update 同样过闸（`DELETE FROM t` 无 WHERE 分支的 truncate 快捷路径已移除——普通用户逐自己的行删）；statistics 对受保护表 num_rows 返回 Absent（防计数侧信道）。

**为什么是"不可表达"而不是"拒绝"**：客户端引用 `_pks_owner`（含嵌套走私）被递归剥离后注入系统条件——伪造这个动作在语言层面不存在。对比 PG：policy 是查询改写，客户端仍可尝试引用系统列。

### principal 的获取

task-local `principal_context`（SM9 认证中间件/API Key 边界注入）。DataFusion 内部 spawn 丢 task-local 的场景用构造期捕获兜底。**无 principal ≠ anonymous 放行**：受保护表在过滤档下 fail-closed（DenyAll）。

## 5. 与 RBAC / 认证的层次（不要跨线混论）

```
① 认证    SM9 验签/API Key → Principal{id, kind, tenant, roles}
② 表级    RBAC：AuthzHook(before_gate) + RbacAuthorizer —— operation × table × role
③ 行级    归属章：owner 等值（本文档）
④ 列级    FieldSecurity hidden/sensitive + ColumnSecurity
```

- RBAC 是**插件**（PksHook），但**默认启用**且 fail-closed（anonymous 走 PUBLIC 角色，只有 Select）。"RLS off 档=不安装即不存在"是对归属层的描述——两层默认值相反，别混。
- **开了 RBAC 解决不了行级谓词**：AuthorizationContext 是表级 Allow/Deny。analyst 被 RBAC 允许 Select 后，行级归 ③ 管。
- 归属绑定的**是认证身份**（SM9 身份标识 `user@org@tenant` → Principal），`PrincipalKind::Agent` 只是种类标签。agent 用自己的身份签名，行归那个身份。

## 6. 已知边界（诚实清单）

| 边界 | 原因 | 计划 |
|------|------|------|
| 谓词仅 owner（等值/身份组） | v1 范围 | §7 P1b |
| 身份组内被攻陷 agent 的写破坏面 | 组语义的固有代价（同"共享账号"） | 运维纪律（映射最小化）；追责链已闭环——审计 extend 自动记 `on_behalf_of`（agent 操作时） |
| ~~zone-map 对字符串 `$in` 不剪枝~~ | **已修复**：`may_contain` 补 Str 字典序区间分支（顺带修掉 Bool 经 as_i64 强转产生荒谬区间的跨家族假阴性）+ `block_may_match`/bloom 认 `$in` 对象（逐元素 OR） | 剩余保守面（非 Str 家族、非 `$in` 对象算子）为正确性设计，非遗漏 |
| ~~on-behalf 审计双值~~ | **已落地**（P2 追责链部分提前）：AuditLeaderHook/AuditValueHook 经 extend 槽记 `{"on_behalf_of": "<user>"}`，信任根为服务端 `__pks_identity_links`（非客户端声明） | §7 P2 剩余部分是"行级委派语义"（`_pks_owner` 记 on_behalf_of 主体），与审计双值不同题 |
| 向量检索 / agent-memory 未接过滤 | 路径未走注入单点 | §7 P3 |
| 存量表补列迁移 | 无 ALTER 基础设施；V3 短行已给存储基础 | §7 P4 |
| 策略调试工具（policy EXPLAIN） | 未做 | §7 P5 |
| QueryView / ColumnarScan 路径 | v1 核验后显式豁免 | 待专项核验 |

运维兜底：owner 档启动 linter（`lint_rls_storage`）列出无归属列的存量表——**上线前必看**。

## 7. 路线图（补齐路径，按性价比排序）

**P1a 身份组归属（已完成，随本文同步）**：`me ∈ owners` 的等价类互通——读侧组判定 + `__pks_identity_links` 超管映射 + `$in` 注入。设计取舍见 §2.3。

**P1b 谓词通用化**——不发明新语言，复用三块现有资产：
1. 策略语言 = DSQP filter DSL（`$eq/$gt/$in` JSON），策略 = 带主体变量的模板：`{"dept": {"$var": "principal.dept"}}`；
2. 编译缓存 = CompiledPolicyCache（租户过滤先例）：principal+policy 编译一次 O(1) 取；
3. 管道 = 同一条 strip-then-inject 下推 scan——性能模型与现在一致，**不是每行调授权器的贵路径**。

原则：**归属恒为地板，策略叠加其上**（有显式策略按策略，没有回落 owner 等值）——否则就把"忘了配 policy 就裸奔"请回来了。

**P2 on-behalf 委派**：`_pks_owner` 记 on_behalf_of 主体、审计记 actor+on_behalf_of 双值。难点：A 委派 B 后，B 的其它行为不能继承 A 的可见性。

**P3 向量/agent-memory**：注入谓词并进向量检索 pre-filter（owner 列就在同一批行里）。

**P4 存量表迁移**：V3 短行语义 = 新列对旧行自动 Null → schema 加列 + 后台增量回填默认 owner + 回填完成前按孤儿行语义（仅超管可见）。**不需要完整 ALTER**，不锁表重建。

**P5 policy EXPLAIN**：注入是单点，dump 某 principal 某查询实际注入的谓词 + 不可见行的决策原因，架构上顺手。

## 8. 测试矩阵与验证门

- 攻击测试：`tests/ownership_rls_attacks.rs`（B1-B10 逐条反证 + 三档矩阵 + DataFusion 路径 + 身份组 6 项，17 个）。单元：hooks::adapters 20 个（闸门决策矩阵/字节精确/三态 resolver）、auth::identity_group 9 个（等价类/环防御/租户隔离/系统表全链路 roundtrip）。
- **RLS_MODE 是进程级全局** → 测试竞态修法：模式 guard 必须在 `TEST_LOCK`（或专用 RLS_TEST_LOCK）内设置/复位（先拿锁再 set；guard 后声明先 drop，仍在锁内）。裸 set 会跨线程竞态（间歇 FAILED 的根因）。
- 验证门：`cargo check --lib` 0 errors；分模块 `--test-threads=2`；**禁全量 lib test**（会打死机器）。
- 每次动过滤/缓存/错误文案，必须重跑攻击矩阵——B 系列三个真 bug 都是它挖出来的。
