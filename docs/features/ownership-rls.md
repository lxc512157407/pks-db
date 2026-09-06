# 默认行级安全（归属章 Ownership RLS）

每个用户默认只能看到和修改**自己的行**——不需要写任何策略。

**源码**: `crates/pks-auth/src/owner_stamp.rs`（核心语义）· `crates/pks-auth/src/identity_group.rs`（身份组）· `crates/pks-engine/src/hooks/adapters/rls.rs`（OwnershipGateHook）· `crates/pks-executor/src/utils.rs`（读侧注入）

**测试**: `tests/ownership_rls_attacks.rs`（B1-B10 攻击矩阵 + 身份组，17 个集成测试）

---

## 30 秒理解

传统数据库的行级安全（如 PG RLS）要你**每张表手写策略**，忘了写就是裸奔——这是生产环境的头号事故源（Supabase 专门做了 security advisor 来抓这个）。PKS-DB 反过来：

- **归属是隐式的**：建表自动注入隐藏系统列 `_pks_owner`，写入自动盖上"这行是谁的"章。
- **过滤是自动的**：任何读操作自动注入 `owner = 当前身份` 条件；你**无法表达**"看别人的行"这个查询——不是被拒绝，是根本构造不出来。
- **配置为零**：C/S、分布式、云形态默认启用（owner 档）；嵌入式默认关闭（off 档，宿主程序即全权）。

```rust
// alice 插入一行（试图伪造归属）
db.insert("orders", {"id": 1, "amount": 100, "_pks_owner": "t1:victim"})
// 实际落库：_pks_owner = "t1:alice"（伪造值被剥离，盖自己的章）

// mallory 查全表
db.select("orders", filters: {})
// 实际执行：owner = "t1:mallory" 注入 → 只见自己的行（0 行）

// mallory 对同 key 覆写 INSERT
// → Err("无权限或目标不存在")——且报错不泄露"这行其实是 alice 的"
```

## 归属规则（一览）

| 操作 | 规则 |
|------|------|
| INSERT | 客户端传入的 `_pks_owner` 一律剥离，盖上当前主体；**超管可显式指定**（代写，归属保持原主人） |
| UPDATE / REPLACE | 永不可修改归属列（偷渡被剥离）；只能命中自己（或本身份组）的行 |
| DELETE | 只删自己（或本身份组）的行（无 WHERE 也一样——不会 truncate 他人行） |
| key 碰撞 INSERT | 目标 key 已存在且 owner ∉ 当前身份组 → 拒（防覆写提权）；组内碰撞 → Duplicate 提示性错误 |
| 读 | 自动注入 owner 条件（单主体等值 / 身份组 `$in`）；`$or`/`$and`/`$not` 嵌套里的归属引用被递归剥离 |
| NULL 归属行 | 仅超管可见可写（存量数据迁移期语义） |
| 内部表 | `__` 前缀（审计/CDC 等）永不过滤 |

**归属值格式**：`"{tenant_id}:{principal_id}"`（无租户用 `_`），由 `owner_value()` 单点构造，字节精确比较（大小写/前后缀仿冒不匹配）。

## 身份组（一个用户身份，多个 agent 互通）

AI 时代一个用户往往有多个 agent（小王的 agent-1 写的数据，小王本人和 agent-2 也该能看见——都是小王的数据）。PKS-DB 的做法是**读侧组判定**：

- 行归属**不变**（`_pks_owner` 仍是单值 = 创建者）；变的是判定——`owner == me` 扩为 `owner ∈ owners_of(me)`。
- 组 = **同一用户身份的整个等价类**：`{用户} ∪ {名下全部 agent}`。用户与每个 agent 互相在彼此的组里（兄弟 agent 之间也互通）。
- **读写全互通**：组内可互相 UPDATE/DELETE（归属保持原创建者——归属列是"出身"，操作者看审计日志）；组内 key 碰撞给 Duplicate（同组=同用户=自己的数据），跨组仍 DENY_OR_MISSING。
- **映射不信客户端**（信任红线）：agent→user 映射存服务端系统表 `__pks_identity_links`，仅超管可管理——agent 不能自证归属，否则任何 agent 自称"我是 alice 的"即可读光 alice 的数据。
- **零迁移、可回滚**：不新增列；解除映射即回到单主体（v1 语义），数据零改动。存量 agent 行在映射建立后回溯生效。

```rust
// 超管建立映射（唯一入口；启动时从系统表自动加载）
db.link_identity("xiaowang-agent-1", "xiaowang")?;
db.link_identity("xiaowang-agent-2", "xiaowang")?;
// 此后：xiaowang / agent-1 / agent-2 三者互相可见全组行、可写
db.unlink_identity("xiaowang-agent-2")?;  // 解除：agent-2 回到单主体
```

无映射的主体 = 单元素组 = 之前的语义，逐字不变（有回归测试锚定）。

## 三档模式

| 档位 | 行为 | 适用 |
|------|------|------|
| `off` | 数据仍盖章，读不过滤 | 嵌入式默认（零开销）；单机自用 |
| `owner` | 有归属列的表按 owner 过滤；**存量无列表放行 + 启动告警** | C/S · 分布式 · 云默认 |
| `strict` | 无归属列的表对非管理员**不可见** | 全新部署、最严合规 |

配置方式（两选一）：

```toml
# pks.toml
[security]
rls_mode = "owner"   # off | owner | strict（非法值启动即拒）
```

```bash
PKS_SECURITY_RLS_MODE=strict ./pks-db
```

## 与其它安全层的关系（不要混）

PKS-DB 的安全是**四层正交结构**，归属章只管其中一层：

```
① 认证（你是谁）      SM9 签名 / API Key → Principal 注入 task-local
② 表级授权（哪张表）  RBAC（AuthzHook 插件 + RbacAuthorizer，角色×操作×表）
③ 行级归属（哪些行）  ← 本文档：owner 等值过滤 + 归属章
④ 列级控制（哪些列）  FieldSecurity（hidden/sensitive）+ ColumnSecurity
```

常见误区：**开了 RBAC 不等于有行级隔离**。RBAC 说"analyst 角色可以 Select analytics 表"——但 analyst 看到的仍是全表（或开归属后只有自己的行）。"部门内共享行"这类任意谓词需求，见 [限制与路线图](#限制与路线图)。

归属章绑定的是**认证身份**（SM9 身份标识或 API Key 主体），不是"某个 agent"——`PrincipalKind::Agent` 只是身份种类标签。一个身份跑多个 agent 的互通语义由**身份组**（上文）提供：组判定在读者侧按身份等价类展开，行上不存"哪些 agent"的清单。

## 设计决策：为什么这样做

深入的设计依据、攻击向量逐条反证、与 PG/Supabase/Firestore 的对比，见 [`docs/deep-dive/ownership-rls-design.md`](../deep-dive/ownership-rls-design.md)。

要点（知其所以然）：

1. **默认拒绝、豁免显式**（PG default-deny 思想）——安全是出厂状态，不是配置成就。
2. **过滤在计划期与存储层，非结果后滤**（USENIX Sec'26 + Firestore "rules are not filters" 教训）——我们取 Firestore 的"走私不可表达"，但不取它的"整个查询拒绝"：注入等值条件，可用性更好。
3. **错误信息防存在性预言机**——行级拒绝与"行不存在"统一文案"无权限或目标不存在"，不能探测别人的 key 是否存在。
4. **fail-closed**——过滤模式下受保护表无认证身份 → 拒绝，不是放行。
5. **缓存必须含主体维度**——结果缓存 fingerprint 含 principal，跨用户不命中（这是攻击测试自己挖出来的真 bug，有回归测试钉死）。

## 运维：启动 linter

`owner` 档启动时自动扫描存储：

- 无归属列的存量表 → **WARN**（列出表名）——这是当前最大的防线缺口，上线前必看日志。
- `off` 档 + 多用户形态部署 → 提示开启。

存量表补列迁移 API 在路线图中（见下）。

## 限制与路线图

当前版本的已知边界，开源用户必须知道：

| 边界 | 状态 | 影响 |
|------|------|------|
| 谓词只有 owner（等值/身份组） | v1 | "部门共享""level>3 可见"等任意谓词 ABAC 不支持（路线图 P1b） |
| 身份组内被攻陷 agent 的写破坏面 | 缓解已落地 | 组内互通意味着一个 agent 被攻陷可写坏全组行——与"共享账号"同源，映射要最小化；**追责链已闭环**：审计 extend 记 `on_behalf_of`（agent 操作时自动写所属用户身份，信任根为服务端 `__pks_identity_links`），事后审计可同时定位 agent（操作者）与用户（身份归属） |
| zone-map 对组 `$in` 的剪枝 | 已修复 | 字符串字典序区间剪枝（`may_contain` Str 分支）+ `$in` 逐元素 OR 判定（zone-map 与 bloom 双路径）——组过滤命中存储聚类时块级剪枝生效，无误剪（假阴性零容忍，非字符串/非 `$in` 形态保守放行） |
| ~~on-behalf 审计双值~~ | 已落地 | 审计 extend 槽记录 `{"on_behalf_of": "<user>"}`（仅 agent 有映射时；普通用户/系统无此值）；`_pks_owner` 行归属语义不变（创建者=出身） |
| 向量检索 / agent-memory 路径 | 已落地（plan24 P1-B） | 向量检索接归属过滤：ANN pre-filter 与 Select 共用同一条 strip-then-inject 管道（`vector_ops/index_ops.rs`、`search_ops.rs`；`$in` 组过滤在 `search_ops_helpers.rs`） |
| 存量表补列迁移 | P4 | owner 档对旧表放行（靠 linter 告警兜底）；strict 档对存量库不可用 |
| 策略调试工具 | 已落地（plan38 S1） | `explain=true` 的 plan JSON 含 `security` 决策树（principal/rls/ownership/verdict/denied_by；`dispatch_validate.rs` explain_security）——为什么查不到可诊断 |

规划中的补法见 deep-dive 文档 §路线图——核心思路：不发明新策略语言，复用 DSQP filter DSL + CompiledPolicyCache + 同一条 strip-then-inject 管道；归属恒为地板，策略叠加其上（保持默认安全性质）。

## 快速验证（自己跑攻击矩阵）

```bash
cargo test --test ownership_rls_attacks -- --test-threads=1
# 17/17 绿 = B1-B10 攻击向量 + 身份组语义全部被验证
# （sql-full feature 下含 DataFusion SQL 路径的攻击测试）
```
