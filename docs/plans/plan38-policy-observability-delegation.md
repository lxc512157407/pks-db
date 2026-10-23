# Plan 38：plan24 P2 收官——策略可观测性与委派三件套

> 日期：2026-08-27。状态：**✅ S1-S3 全部完成**（S1 policy EXPLAIN = `ee51bcd2`、
> S2 identity EAV 委派 = `669993fa`、S3 条件脱敏 = `536b956b`；验收 8+9+7 全绿）。
> S2 附带修复存量隐患：组变更（link/attrs）此前不清精确值缓存。
> 前置：plan24 P0a/P0b/P1-A/P1-B 已全部落地（P0b = `98707a35`，P1-B = `200b43a7`）。
> 依据：plan24.md §P2 原文（可观测性与委派）。
> 纪律：独立立项不夹带；每块独立验收；遵循 AGENTS.md 插件优先 + feature 化。

---

## 0. 定位

P2 是 plan24 的收尾段，三个**互相独立**的功能块（无依赖关系，可分别实施/单独回滚）：

| # | 块 | 一句话 | 体量估 |
|:--|:---|:---|:---|
| A | policy EXPLAIN | 把 strip-then-inject 管道的决策过程回放成 JSON 决策树 | ~1 天 |
| B | 任务作用域委派 | `__pks_identity_links` 增加时间窗（validity_start/end）| ~1-2 天 |
| C | 条件脱敏 | column_security 增加谓词条件（脱敏与否取决于行数据）| ~1-2 天 |

---

## 1. S0 调研结论（已核实，file:line 当前工作树锚点）

### 1.1 现状锚

- **Explain 已有骨架**：`dispatch.rs:169` `req.explain` → `dispatch_validate.rs:146`
  `execute_explain`——只输出 engine/indexes/scan_strategy，**不含任何策略层信息**。
- **strip-then-inject 管道**：`owner_stamp.rs:231 apply_owner_read_filter` +
  `rls.rs apply_rls_filters`——决策点集中在 `extract_table_filters`
  （`executor/utils.rs:55`），但决策**不留下痕迹**（返回 bool，无原因记录）。
- **identity_links 现状**：`identity_group.rs:42` 单表 2 字段（agent_id/user_id），
  无时间窗；`load_from_storage` 启动全量加载，无 validity 过滤。
- **column_security 现状**：`column_security.rs:36` 规则 = `(table, column) ->
  allowed_roles`——**纯角色判定，无条件维度**；`filter_row`（:153）按角色移除列。
- **FieldSecurity**（schema 驱动 hidden/sensitive）与 ColumnSecurity 互补，
  select 路径 `select.rs:260` 已接。

### 1.2 关键设计裁定（S0 拍板，实施遵循）

1. **B 的 schema 演进选 EAV 模式**（plan24 原文两选一）：
   新建 `__pks_identity_attrs(link_id, attr_key, attr_value, validity_start,
   validity_end)`——零 DDL 加属性；时间窗是**属性而非列**（validity 作为
   保留 attr_key）。旧表 soft deprecate：保留读写（无属性 = 永久有效），
   下一主版本删除。
   - 理由：plan24 原文"一步到位用 EAV 模式，未来加属性零 DDL"；v2 专列表
     每加一种委派属性都要再 ALTER，与 EAV 相比无优势。
2. **A 不新操作码**：扩展现有 `explain=true` 响应，在 plan JSON 里加
   `security` 节点（决策树）。理由：DSQP 操作集刚冻结（74→BNF 同步），
   不为可观测性破例加码；且 explain 的语义本来就是"回放决策"。
3. **C 的谓词语法复用 filters 子集**：脱敏条件 = 现有 filter 谓词语言
   （`$eq/$in/$gt...`）作用在**行数据**上——命中 = 脱敏（或反向 exposed_when）。
   不发明新 DSL（plan24 原文"脱敏条件=filter 谓词"）。
4. **三块全走插件/配置面**，不碰主路径：
   - A：决策记录在 `extract_table_filters` 内部累积（已有函数，加返回字段）；
   - B：系统表 + `IdentityGroupRegistry` 扩展（内存判定加速，表是事实源）；
   - C：`ColumnSecurityPolicy` 增条件规则类型 + `filter_row` 求值。

---

## 2. 实施设计

### 2.A policy EXPLAIN（S1）

**输入**：`explain=true` 的 Select（含向量检索）。
**输出**（plan JSON 新增 `security` 节点）：

```json
"security": {
  "principal": {"id": "alice", "roles": ["read_write"], "tenant": "t1"},
  "identity_group": ["t1:alice", "t1:agent-1"],
  "rls": {"applied": true, "predicate": {"tenant_id": "t1"}},
  "ownership": {"applied": true, "predicate": {"_pks_owner": {"$in": ["t1:alice", "t1:agent-1"]}},
                "stripped_client_refs": ["_pks_owner"]},
  "column_security": {"removed_columns": ["ssn"], "reason": "role not in ['hr']"},
  "verdict": "allowed" | "denied",
  "denied_by": "ownership" | "rls" | "column_security" | null
}
```

**实现路径**：
1. `owner_stamp.rs`：`apply_owner_read_filter` 增 `TraceRecorder` 可选参数
   （`Option<&mut DecisionTrace>`，None = 零开销现状不变）；记录决策点、
   注入的谓词、剥离的客户端引用。`rls.rs` 同构。
2. `extract_table_filters`（utils.rs）内部建 trace，挂到 task-local 或经
   ExplainCtx 传递；`execute_explain` 读出并组装 `security` 节点。
3. denied 场景：trace 记录 `denied_by` 后照常返回 Err（explain 不改变拒绝语义）。

**验收**：owner 档下 explain 输出含注入谓词与身份组；客户端走私 `_pks_owner`
时 stripped_client_refs 有记录；off 档 explain 无 security.applied=true。

### 2.B 任务作用域委派（S2）

**新系统表**（SYSTEM_TABLES 白名单追加）：

```
__pks_identity_attrs(
  link_id     STRING  -- = stable_str_key(agent_id)（与旧表行 key 同源可 join）
  attr_key    STRING  -- 保留键: "validity_start"/"validity_end"（Unix 秒）
                        业务键: 任意（如 "scope:backup", "delegate_of"）
  attr_value  STRING
)
```

**语义**：
- 旧表有 link + 无 validity 属性 = 永久有效（现状语义，零迁移）；
- `validity_start > now` 或 `validity_end < now` → 该 link 在
  `owners_of` 判定中**不生效**（组收缩，读侧即时）；
- 其余 attr_key 透传给上层（P2 本身只消费 validity 两个键）。

**实现路径**：
1. `identity_group.rs`：`IdentityMapRegistry` 式新增 attrs 表 ensure/load；
   `owners_of` 判定前按 now 过滤 validity。
2. 超管 DML：`set_identity_attr / clear_identity_attr`（写穿表 + 内存）。
3. 旧表不动（soft deprecate 注释标注）。

**验收**：link 带 `validity_end=过去` → 组判定回到单元素；`validity_start=未来`
同理；无属性行行为与现状逐字一致（回归锚）；非超管 DML 拒绝。

### 2.C 条件脱敏（S3）

**策略模型扩展**（`column_security.rs`）：

```rust
pub struct ConditionalMask {
    pub column: String,
    /// 命中 = 执行 mask（脱敏）；策略作者用 exposed_when 表达反向需自行取反
    pub when: HashMap<String, Value>,   // 现有 filter 谓词子集
    pub mask: MaskAction,               // Remove | Mask 全显 "***" | Partial(保留前 N 位)
}
```

**求值**：`filter_row` 对每条 conditional 规则：角色门（既有）通过后，
再对**当前行数据**求值 `when` 谓词——命中才 mask。
谓词求值器复用 bitcask/executor 侧已有的 `value_match_str` 家族语义
（executor `filter.rs` 的谓词匹配），在 pks-auth 内做行级轻量实现
（不引 executor 依赖——auth 不依赖业务 crate 铁律）。

**验收攻击矩阵**：
- 行级正确性：`salary > 100000` 的行 ssn 被 mask，`<=` 的行可见；
- 角色门优先：hr 角色对全部行可见 ssn（条件规则不越角色门）；
- 超管豁免不变；
- 谓词不命中 = 不脱敏（fail-open on predicate match，fail-closed on role）。

---

## 3. 阶段划分

| 阶段 | 内容 | 依赖 |
|:--|:--|:--|
| S1 | policy EXPLAIN（A 块） | 无 |
| S2 | identity attrs 表 + validity 委派（B 块） | 无 |
| S3 | 条件脱敏（C 块） | 无 |
| S4 | 三块文档落账（plan24 P2 状态头 + features 文档） | S1-S3 |

每块独立提交、独立验收；中断任一块不影响其余。

## 4. 不做的（边界）

- 不做 Cedar/OpenFGA 前端（plan24 长线，另行立项）；
- 不做 `$var` 模板谓词（P1-A scope gate 结论未触发）；
- 不做旧 `__pks_identity_links` 的物理删除（下一主版本）；
- 不改 filters 谓词语言本身（C 只消费不扩展）。

## 5. 风险

- B 的 validity 过滤在 `owners_of` 热路径加时间比较——纳秒级，可忽略；
- A 的 trace 收集在非 explain 路径必须零分配（Option None 短路）；
- C 的谓词求值器与 executor 侧语义漂移风险——以共享测试向量锚定
  （auth 内嵌与 executor filter 相同的用例表）。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-auth/src/identity_group/tests.rs:1`
  - `crates/pks-auth/tests/rls_tenant_isolation_tests.rs:3`
  - `crates/pks-auth/src/owner_stamp/rls_mode_and_decision_tests.rs:7`
- **登记册 note**：plan38 同号双子文档 S1-S3完成(policy_explain/EAV委派/脱敏功能在库)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

