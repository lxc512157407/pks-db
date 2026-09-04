# PKS-DB 插件生态（PksHook）定位文档

> **文档级别**：公开市场营销材料  
> **最后更新**：2026-08-11  
> **对应路线图**：Phase 2-D — 管道+钩子架构 → 插件生态

---

## 1. 插件优先架构的差异化竞争力

### 1.1 核心论点

**PKS-DB 是唯一以"插件优先"为第一性的分布式数据库内核。**

不是"支持扩展"（PostgreSQL），不是"提供 JavaScript API"（MongoDB），而是**每一个横切能力默认都是插件**：权限、审计、加密、限流、CDC、热区管理、缓存失效……全部通过 `PksHook` trait 挂载到统一管道，不挂载即不存在，零侵入主路径。

### 1.2 竞品对比

| 维度 | PostgreSQL | MongoDB | PKS-DB |
|:---|:---|:---|:---|
| **插件机制** | CREATE EXTENSION（C ABI） | JavaScript plugins（Atlas only） | PksHook trait（Rust，编译期检查） |
| **横切能力** | 需修改源码或 supervisor | 需 Atlas 商业版 | 默认插件化，主路径零改动 |
| **安全审计** | pg_audit（外部扩展） | Atlas 审计（云服务绑定） | AuditLeaderHook/AuditNodeHook/AuditValueHook（原生） |
| **权限控制** | 内置 RBAC，不可扩展 | 内置 RBAC，不可扩展 | AuthzHook + FreshnessHook + 自定义限流/校验 |
| **CDC** | logical decoding（插件） | Change Streams（内置） | CdcHook（插件，可替换） |
| **多租户** | schema + RLS | database per tenant | RateLimitHook + 自定义 before_gate |
| **部署形态** | 仅 C/S | 仅 C/S（Atlas） | 嵌入式/C/S/分布式/云原生一套内核 |

### 1.3 为什么这很重要

```
PostgreSQL 扩展开发流程：
  1. 写 C 代码，遵守 PG 内部 ABI
  2. 编译成 .so，需 superuser 安装
  3. 修改 postgresql.conf，重启
  4. CREATE EXTENSION ...
  5. 升级 PostgreSQL 主版本 → 扩展很可能编译失败

MongoDB 插件开发流程：
  1. 写 JavaScript（Atlas only）
  2. 绑定 MongoDB Atlas 云服务
  3. 无法在嵌入式/自托管场景运行

PKS-DB 插件开发流程：
  1. 写 Rust，实现 PksHook trait
  2. cargo build，零外部依赖
  3. HookRegistry::new().with(Arc::new(MyHook))
  4. 同一份代码在全部 5 种部署形态下工作
```

---

## 2. PksHook 架构概览

### 2.1 统一管道 + 10 个挂载点

```
写数据流：客户端请求 → 认证 → ③闸门 → ④WAL → ⑤攒批 → Raft → 节点apply
                                ↑          ↑        ↑         ↑
                           before_gate  before_wal on_batch before_node
                           after_gate   after_wal after_batch after_node
                                ↓
                           on_access（认证前，凡到即记）
```

| 挂载点 | 时机 | 可短路 | 典型插件 |
|:---|:---|:---|:---|
| `on_access` | 认证前 | 否 | AccessLogHook |
| `before_gate` | 闸门（WAL 前） | ✅ 可 | AuthzHook、FreshnessHook、RateLimitHook |
| `after_gate` | 闸门后 | 否 | 计费、监控 |
| `before_wal` | WAL 前 | 否 | 预写校验 |
| `after_wal` | WAL 后 | 否 | HotRegionHook、AuditValueHook |
| `before_batch` | 攒批前 | 否 | 计时起点 |
| `on_batch` | 攒批执行 | ✅ 可失败 | RaftFlowHook |
| `after_batch` | 攒批后 | 否 | 计时终点、监控 |
| `before_node` | apply 前 | 否 | 观测 |
| `after_node` | apply 后 | 否 | 缓存失效、ACL 变更、CDC |

### 2.2 关键设计决策

| 决策 | 选择 | 为什么 |
|:---|:---|:---|
| 钩子存储 | `Vec<Arc<dyn PksHook>>` | trait object，外部 crate 可实现 |
| 注册方式 | `HookRegistry::new().with(hook)` | Builder 风格，链式注册 |
| 短路机制 | `GateAction::ShortCircuit(Err)` | before_gate 专用，不进 WAL |
| on_batch 语义 | 返回 `PksResult<()>` | 可失败上抛（Raft flow 中止） |
| 上下文 | `HookCtx` / `AccessCtx` | 按挂载点填充不同字段 |

---

## 3. 开箱即用的内置插件

| 插件 | 挂载点 | 功能 | 文件 |
|:---|:---|:---|:---|
| `AuthzHook` | before_gate | RBAC 授权检查 | `crates/pks-engine/src/hooks/adapters/authz.rs` |
| `FreshnessHook` | before_gate | SM9 会话新鲜度窗口 | `crates/pks-engine/src/hooks/adapters/freshness.rs` |
| `AuditLeaderHook` | after_gate | Leader 侧审计日志 | `crates/pks-engine/src/hooks/adapters/audit.rs` |
| `AuditNodeHook` | after_node | 节点 apply 审计 | `crates/pks-engine/src/hooks/adapters/audit.rs` |
| `AuditValueHook` | after_wal | 值级审计（Old/New） | `crates/pks-engine/src/hooks/adapters/audit.rs` |
| `AccessLogHook` | on_access | 凡到即记访问日志 | `crates/pks-engine/src/hooks/adapters/access_log.rs` |
| `HotRegionHook` | after_wal | 热区自动注册 | `crates/pks-engine/src/hooks/adapters/hot_region.rs` |
| `RaftFlowHook` | on_batch | Raft 复制流程 | `crates/pks-engine/src/hooks/adapters/raft_flow.rs` |
| `CdcHook` | after_wal | 变更数据捕获 | `crates/pks-engine/src/hooks/adapters/cdc.rs` |

> 上表为首批 9 插件。此后增补的适配器（JwtAuthHook/RlsHook/OwnershipGateHook/IntentDefenseHook/AlertWebhookHook/QueryAuditHook/MaskingHook/ColumnSecurityHook 等）不逐行维护本表，全量清册以 grep 为准（文档不写行号，防漂移）：`grep -rn "impl PksHook for" crates/pks-engine/src/hooks/adapters/`

---

## 4. 第三方插件开发示例

### 4.1 最小插件（5 分钟上手）

```rust
use pks_db::hooks::{GateAction, HookCtx, HookRegistry, PksHook};
use pks_db::storage::wal::WalOpType;

#[derive(Default)]
struct MyFirstHook;

impl PksHook for MyFirstHook {
    fn name(&self) -> &'static str { "my-first-hook" }

    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        if ctx.table == "forbidden_table" {
            return GateAction::ShortCircuit(Err(
                pks_db::error::PksError::Internal("access denied".into())
            ));
        }
        GateAction::Continue
    }
}

// 注册
let registry = HookRegistry::new()
    .with(Arc::new(MyFirstHook::default()));
```

### 4.2 可运行示例：RateLimitHook

```bash
cargo run --example plugin_template
```

输出演示：
- 同一 principal 连续 5 次请求 → 前 3 次放行，后 2 次限流
- 等待 1 秒令牌补充 → 第 6 次放行
- 不同 principal（bob）独立计数 → 各自 3 次放行

完整源码：`examples/plugin_template/main.rs`

---

## 5. 与 PostgreSQL Extensions 的深度对比

| 能力 | PostgreSQL | PKS-DB |
|:---|:---|:---|
| **开发语言** | C（必须遵守 PG ABI） | Rust（任意 Rust 代码） |
| **编译隔离** | .so 动态链接，版本绑定 | 静态链接，cargo 统一编译 |
| **安装权限** | 需 superuser / CREATE EXTENSION | 进程内注册，无需特殊权限 |
| **类型安全** | C 指针，unsafe 常见 | Rust 类型系统，编译期检查 |
| **横切能力** | 侵入源码或 event trigger | PksHook 插件，主路径零改动 |
| **多租户** | schema + RLS（有限） | 自定义 before_gate 全权控制 |
| **审计** | pg_audit / pgaudit | AuditLeaderHook + AuditNodeHook + AuditValueHook |
| **限流** | 无内置，需 pg_ratelimit | RateLimitHook（示例） |
| **CDC** | logical decoding / wal2json | CdcHook（插件化） |
| **升级兼容** | 主版本升级常破坏扩展 | 同一份 Rust 代码跨版本编译 |

---

## 6. 生态路线图

| 里程碑 | 内容 | 时间 |
|:---|:---|:---|
| **Phase 2-D 完成** | RateLimitHook + 插件模板 + 定位文档 | 2026-08 |
| **Phase 2-E** | 插件市场 registry（发现/版本/依赖） | 2026-Q3 |
| **Phase 3-A** | wasm 支持（PksHook WASM target，多语言插件） | 2026-Q4 |
| **Phase 3-B** | 插件热加载（无需重启进程替换钩子） | 2027-Q1 |
| **Phase 3-C** | 官方插件市场 + CI/CD（类似 npm install pks-hook-xxx） | 2027-Q2 |

---

## 7. 结论

PKS-DB 的插件生态不是"另一个扩展机制"，而是**数据库架构的范式转变**：

- PostgreSQL：内核 + 扩展（两元对立，扩展是外人）
- MongoDB：内核 + 云服务插件（封闭生态）
- **PKS-DB：内核就是一组插件的组合（一切皆插件）**

这意味着：
1. **任何横切能力都可以独立迭代**：审计团队可以发新版 AuditHook 而不碰内核
2. **第三方可以安全地贡献插件**：Rust trait + cargo 依赖，不污染主代码库
3. **客户可以私有定制**：内部合规插件不须开源，只须实现 trait

> **一句话**：PostgreSQL 有世界上最丰富的扩展生态，但那是 30 年在 C 语言里攒出来的；PKS-DB 从第一天起就把"插件优先"刻进架构，这是后发优势。
