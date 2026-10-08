# 技术债务修复方案

> **创建日期**：2026-07-03
> **对应文档**：[TECH_DEBT_DISCUSSION.md](TECH_DEBT_DISCUSSION.md)（当前剩余 12 项）
> **方法**：逐项源码核查后，按"是否真问题 / 收益 / 工作量 / 风险"分类，给出建议动作。
> **核心结论**：12 项中**仅 2 项建议立即改代码**（#123、#72 临时缓解），**1 项需先调查**（#115），**6 项是已正确外包加锁的文档约束、建议仅修正/澄清文档**（A1、#89、#87、#110、#111、#QF-1），**3 项推迟**（#72/#74 完整鉴权、#DEP-3、#FUZZ-1）。

---

## 总览表

| 编号 | 真问题？ | 建议动作 | 工作量 | 优先级 |
|---|---|---|---|---|
| **#123** | 是（健康检查缺失） | ✅ 加 `missing_plugins()` | 低（半天） | **P1 立即** |
| **#72** | 是（无鉴权） | ✅ 加 `actuate_enabled` 开关（临时缓解） | 低（半天） | **P1 立即** |
| **#115** | 待定（根因未确认） | 🔍 先复现 + 定位，再修 | 中（调查） | **P2 调查** |
| **#89** | 否（描述不准） | 📝 修正文档；`&self` 清理可选 | 低 / 中 | P3 文档 |
| **A1** | 否（重建需求假设性） | 📝 降级为"可接受现状" | — | P3 文档 |
| **#87** | 否（已正确外包加锁） | 📝 保持文档约束 | — | P3 文档 |
| **#110** | 否（同 #87） | 📝 保持文档约束 | — | P3 文档 |
| **#111** | 否（同 #87） | 📝 保持文档约束 | — | P3 文档 |
| **#QF-1** | 否（delete 非热路径） | 📝 保持现状 | — | P3 文档 |
| **#74** | 设计决策 | ⏸️ 随 #72 插件体系 | 大 | P4 推迟 |
| **#DEP-3** | 可选优化 | ⏸️ 不强制 | — | P4 推迟 |
| **#FUZZ-1** | 基础设施 | ⏸️ Linux CI 节点 | 运维 | P4 推迟 |

---

## 一、建议立即修复（P1）

### #123 — `from_config` 插件加载失败 log-and-continue

- **核查结论**：[registry.rs:102-106](../src/plugin/registry.rs#L102) `PluginRegistry` 仅有一个字段 `plugins: RwLock<HashMap<String, Arc<dyn Plugin>>>`；`from_config`（L143-166）失败时 `tracing::error!` 后继续，**不记录失败信息**；`with_defaults`（L123）用 `.expect()`。同类访问器 `list()/contains()/count()`（L230-241）已有现成模式。
- **方案**：
  1. 新增字段 `failed: RwLock<Vec<(String, String)>>`（插件名 + 失败原因）
  2. `from_config` 在 log-and-continue 时同步 push 到 `failed`
  3. 暴露 `pub fn missing_plugins(&self) -> Vec<String>`
  4. 健康检查端调用 `missing_plugins()` 上报
- **工作量**：半天。**风险**：低（纯增量，不改现有行为）。

### #72 — actuate 无鉴权（临时缓解）

- **核查结论**：[actuate.rs:47-66](../src/executor/actuate.rs#L47) `validate_actuate_target` 仅有 shell 注入 / 路径穿越过滤；**无 `actuate_enabled` 开关**（文档提到的建议项未实现）。完整用户鉴权是 greenfield（仅有应用级 `VectorRbac`、agent 级 `SandboxRegistry`，无全局用户/会话概念）。
- **方案（临时缓解，非完整鉴权）**：
  1. 配置项 `security.actuate_enabled: bool`（默认 `false`）
  2. actuate 入口先查配置，关闭时直接拒绝（返回明确错误，不静默）
  3. 文档标注"完整 MCP 权限体系随插件化推进（见 #74）"
- **工作量**：半天。**风险**：低。**收益**：默认关闭高危操作，部署更安全。
- **不做**：完整鉴权体系（#74）—— 设计决策，需单独立项。

---

## 二、需先调查（P2）

### #115 — SM9 verify 多消息间歇性失败

- **核查结论（重要）**：三个缓存结构本身**看起来正确**——
  - `MILLER_LINE_CACHE`（[precomputed.rs:35](../src/crypto/sm9/pairing/precomputed.rs#L35)）：key = EcPoint2 全部 16 个 u64 word（无截断），value = `Arc<MillerLineTable>`（不可变，hit/miss 都 `Arc::clone`）。**verify 路径用的是这个**（`cached_miller_lines(ppub)`，ppub 在同一 master key 下跨消息一致）。
  - `GT_FIXED_POW_CACHE`（[wrap.rs:35](../src/crypto/sm9/wrap.rs#L35)）：key = Fp12 全部 48 word，value = `Arc<>`。**仅在 sign 路径**，不在 verify。
  - `G_PRECOMP_CACHE`（[key.rs:23](../src/crypto/sm9/key.rs#L23)）：value 是裸 `Fp12`（非 Arc），hit 时 `remove → insert → return value` 有可疑 move 语义——**但该缓存只在 key 生成 / wrap 用，不在 verify 路径**，故**不是 verify 失败的直接原因**。
  - 现有测试 [sm9_signature_coverage_tests.rs:404](../tests/sm9_signature_coverage_tests.rs#L404) **只断言 `sign_ok >= 3`，不验证 verify**——即"间歇失败"目前**没有可复现的断言**。
- **结论**：根因**未确认**，现有证据不足以支持直接打补丁（避免投机性修改密码学代码）。
- **方案（调查先行）**：
  1. 写一个**严格断言 verify** 的复现测试：同一 master key 对 N 条消息 sign+verify，全部 `assert!(verify)`，循环跑多轮 / 多 seed
  2. 若能复现 → 在 `verify_with_multi_miller`（[sign.rs:100](../src/crypto/sm9/sign.rs#L100)）加 tracing，对比"单消息成功 vs 多消息失败"的中间配对值，定位首个发散点
  3. 候选嫌疑（按可能性）：① 配对运算在特定输入下的数值边界 bug（非缓存）；② `G_PRECOMP_CACHE` move 语义污染（若 verify 间接依赖）；③ 缓存线程安全（虽是 `Mutex`，但需确认无 lock 外共享）
  4. 定位后再修，补 KAT 测试
- **工作量**：1-2 天调查。**风险**：密码学代码，改前必须复现 + KAT。

---

## 三、文档修正（代码不动，P3）

> 这几项经核查都是**已正确外包加锁的设计取舍**或**描述不准**，无需改代码，只需修正 [TECH_DEBT_DISCUSSION.md](TECH_DEBT_DISCUSSION.md) 让记录与源码一致。

### #89 — search "双重锁"描述不准

- **核查结论**：`VectorStore` 本身**无内部锁**（[core.rs:19](../src/storage/vector/store/core.rs#L19) 全是普通 HashMap/Option）。其内部 `VectorEngineRouter` 有 `RwLock`（utune/quake）。调用方用 `Arc<PLMutex<VectorStore>>` 外层加锁（[state.rs:58](../src/executor/state.rs#L58)）。
- **真相**：不是 VectorStore "有 Mutex 又 &mut self" 的双重锁；而是**外层 PLMutex 与 router 内部 RwLock 冗余**（外层独占时内层锁形同虚设），`&mut self` 对只读 search 属于**不必要**。
- **建议**：修正文档措辞；`search` 改 `&self` 属可选清理（中等工作量，触及 executor 锁模型），**推迟**。

### A1 — GPU OnceLock

- **核查结论**：`get_gpu_ctx()` 仅 **1 个直接调用点** + `with_gpu_lock()` **2 个间接点**（共 3 处，[public_api.rs](../crates/pks-gpu/src/gpu/public_api.rs)）。**当前无任何驱动崩溃恢复 / hot-reload 代码路径**（重建需求是假设性的）。
- **建议**：降级为"可接受现状"——OnceLock + STATIC_OK 标注对当前需求足够；改为 `Arc<RwLock<Option<…>>>` 属 YAGNI，**推迟到真有重建需求时**。

### #87 / #110 / #111 — 外包加锁（已正确）

- **核查结论**：三者均已在外层正确加锁，类型系统强制独占：
  - #87 `KnowledgeGraph` ← `RwLock<KgManager>`（[state.rs:74](../src/executor/state.rs#L74)）
  - #110/#111 `EqualityIndex`/`RangeIndex` ← 同一个 `parking_lot::Mutex<GlobalSecondaryIndex>`（[global.rs:16](../src/storage/secondary_index/global.rs#L16) + [state.rs:98](../src/executor/state.rs#L98)）
- **建议**：保持"文档约束"状态。结构体已自带 B87/B110/B111 并发安全注释，可接受。改内部锁收益低、工作量中，**不做**。

### #QF-1 — QuotientFilter::delete O(n)

- **核查结论**：`delete`（[quotient_filter.rs:320](../src/storage/quotient_filter.rs#L320)）**非任何生产热路径**（仅测试调用；生产只用 insert/contains）。正确 O(1) 原地删除需 200-400 行新逻辑（左移紧缩 + 幻影位维护 + 环绕 cluster + oracle），且现有点缀原语（find_run_start/shift_insert）不足。
- **建议**：保持现状（重建式保证正确），文档已充分说明。**不做**，除非未来 delete 成热路径。

---

## 四、推迟（P4）

| 编号 | 原因 |
|---|---|
| **#74** | 完整 MCP 权限体系是设计决策，依赖插件化框架（已有 `src/plugin/`），需单独立项；#72 临时开关先顶 |
| **#DEP-3** | 传递依赖 ~308 是 Rust 生态常态，影响低；清理是可选优化，不强制 |
| **#FUZZ-1** | cargo-fuzz Windows MSVC 限制属平台问题；解法是 Linux/WSL CI 节点跑 `cargo +nightly fuzz`，属运维任务非代码 |

---

## 推荐执行顺序

1. **本次可收尾**：#123（missing_plugins）+ #72（actuate_enabled 临时开关）—— 共约 1 天，纯增量、低风险
2. **下一迭代**：#115 复现调查（写严格 verify 断言测试 → 定位根因 → 修复 + KAT）
3. **顺手做**：修正 [TECH_DEBT_DISCUSSION.md](TECH_DEBT_DISCUSSION.md) 中 #89 / A1 的描述，让记录与源码一致
4. **长期/立项**：#74 完整鉴权体系、#FUZZ-1 Linux CI 节点

---

> **说明**：本方案基于 2026-07-03 源码逐项核查。标记"📝 文档"的项不涉及代码变更，仅为让技术债记录与现状一致。密码学项（#115）严禁投机性修改，必须复现 + KAT 验证。
