# plan35：DSQP 协议规范化——开源前必须完成的"协议即产品"

> 立项日期：2026-08-24。状态：**✅ 已收口（2026-09-06 执行落账，验收门 1-5 全部达成）**——
> 规范本体 = `docs/dsqp.md` v1.6（plan37 定稿，2512 行）；版本协商全通道落地
> （`protocol_version` 一等字段 + HTTP header 双落点 + 协商驱动回显，wire 零变化）；
> 规范↔代码零漂移门 `tests/dsqp_spec_drift_tests.rs`（规范改动必红）；golden 对
> 8/8 不动。逐门验收记录见 §4；§5 开放讨论题缺省裁决已追记。
> 来源：三方对照基准收尾后的架构讨论（用户 + ZCode），核心命题由用户拍板：
> **PKS-DB 是 DSQP 的标准实现，协议本身就是产品——开源前必须把协议从"内部接口"升格为"可开放的规范"。**
> （§3 依赖表写于 2026-08-24，其中 plan29/30/32/34 的"未开工/进行中"状态已全部过期——
> 各前置均已收官，见各 plan 文档；§3 保留为立项时序档案不再逐行更新。）

## 1. 问题定义

DSQP 当前是"单厂商内部协议"：设计上具备标准潜质（操作码强类型可校验、
RBAC/审计挂在操作级、MCP 清单自动派生、五形态统一入口），但没有独立规范文档、
没有版本协商、没有兼容性承诺、没有第二个实现。**没有第三方实现的"协议"只是
"接口"**——开源后若协议随代码一起漂移，外部采用者无从跟进，AI 原生数据库
操作协议这个空位（2026 年仍空着）就与我们无关。

### 历史教训（为什么"标准是采纳游戏"）

SQL 赢在 IBM、ODBC 赢在微软、Postgres 线协议成为事实标准赢在驱动生态、
Arrow 赢在不选边站（中立基金会 + 所有主流引擎共同实现）。**单厂商内部协议
直接成为行业标准近几十年几乎没发生过**——所以 plan35 的目标不是"成为标准"，
而是"让协议具备被采纳的资格"：规范独立、版本稳定、有中立的数据面。

## 2. 目标与非目标

### 目标（开源前完成）

1. **协议规范独立成文**：`docs/protocol/dsqp-spec.md`（中英双语可后补），
   从代码抽出：操作码语义表（现 `src/protocol/operation.rs` 宏定义）、
   请求/响应结构、错误码体系（对接 i18n-design 的错误码目录）、
   认证/权限挂钩点、版本协商字段。规范与代码同步的机制（宏即单一事实源，
   文档生成器校验漂移）一并设计。
2. **协议版本化**：`protocol_version` 字段进握手/请求头；兼容策略成文
   （同大版本内向后兼容，废弃操作码走弃用周期）。开源第一天起就有版本承诺，
   比开源后再补容易一百倍。
3. **数据面定 Arrow IPC，不发明轮子**：跨进程传输编码分双轨——
   小负载（元数据/单行操作）保留 JSON（可读、调试友好、MCP 兼容）；
   大结果集（扫描流/分布式节点间回传）采用 Arrow IPC 编码（内容协商选择）。
   这不是改存储格式：磁盘 PAX 私有二进制不动、进程内 ChunkColumn 零拷贝不动，
   **Arrow 只作线上信封**（参照 DuckDB/ClickHouse：自研存储 + 边界出 Arrow）。
4. **传输层修正**：`grpc_node_client` 现为 HTTP+JSON（名不符实）。规范成文时
   明确传输绑定：嵌入式（进程内直调）/ C-S 与分布式（HTTP，双内容编码）/
   MCP（stdio+SSE）。是否升级真 gRPC/protobuf 另议（非本 plan 范围）。
5. **MCP 面完整可用**：AI 原生形态是协议最强卖点——操作码清单自动派生机制
   保持，MCP 工具调用全走 DSQP，作为规范的第一个"外部消费者"验证协议完备性。
6. **兼容性测试基建**：协议契约测试（golden 请求/响应对），规范改一处、
   测试红一处——防"代码改了文档没改"的漂移。

### 非目标（明确不做）

- ❌ **不改 SQL 的地位**：DSQP 是协议层/五脏六腑，SQL 是表达层/大脑——
  上下层分工，不做"DSQP 替代 SQL"（内部已论证，见讨论结论）。
- ❌ **不改存储格式**：PAX 私有二进制不动，"只有出入口序列化、内部全二进制"
  架构不变（arrow_conv 只在边界）。
- ❌ **不追求大而全的操作码**：协议保持小、稳、可校验——每加一个操作码
  都是永久兼容性负债。
- ❌ **不立即切换现有 JSON 出口**：客户端响应/节点通道现格式保持，
  Arrow IPC 作为增量双轨（内容协商），等分布式大结果集基准画像出来再优化编码路径。
- ❌ **中立基金会托管**：先有采纳再谈治理，至少 2-3 个外部实现后才考虑。

## 3. 依赖与排序（为什么不能现在动）

| 前置 | 状态 | 说明 |
|:--|:--|:--|
| plan29 流式执行 | 未开工 | Q10 254.7s / Q19 91.4s 离群是实测铁证，优先级最高——协议规范化不解决性能，性能却决定开源的演示底气 |
| plan34 crate 拆分 | 进行中（同事） | `protocol/` 与 `distributed/` 均在 WIP 域；规范抽取依赖拆分后的 crate 边界稳定 |
| plan30 剪枝 / plan32 零拷贝共享 | 排队中 | 同为性能线，先于协议定稿 |
| 分布式大结果集基准画像 | 缺失 | 节点通道 Arrow IPC 的收益量化依据（当前 JSON 吃亏场景无数据） |

**排序结论**：plan29 → plan30/32 → plan34 收尾 → **plan35**（协议规范化）
→ 开源发布。plan35 本体工作量约 2-3 周（规范成文 + 版本字段 + 契约测试 +
双轨编码骨架），但必须等 WIP 域清净后开工。

## 4. 验收门（草案，开工时细化）→ **执行落账（2026-09-06，见逐门状态）**

1. ~~`docs/protocol/dsqp-spec.md` 存在~~ → **以 `docs/dsqp.md` 为规范本体**
   （plan37 v1.6 定稿 966a24c3 已入库 2512 行——独立成文实质达成；不再另立
   dsqp-spec.md 造成两份手工维护规范，正是 §6 反对的漂移源）。操作码语义表
   零漂移校验 ✅ `tests/dsqp_spec_drift_tests.rs`（宏 `all_operation_names()`
   单一事实源 ↔ spec §2.0 速查表双向对账 + §九 最新版本 == 实现常量——
   规范改动必红）。版本协商 ✅（§10.3.3 已回写定稿语义）。错误码/双内容
   编码/认证挂钩点 ✅（spec §10.3/§2.7/v1.6 变更日志既有覆盖）。
2. ✅ **protocol_version 已落地**：`DsqpRequest.protocol_version`（一等字段）
   + HTTP `DSQP-Version` header 双落点（body 优先）；支持集 1.0..=1.6
   （"加不加删"）；未声明 = wire 零变化（golden 8/8 不动）；更高/非法版本
   fail-closed 拒绝（错误含支持集自愈）。e2e 5/5（tests/plan35_protocol_version_tests.rs）
   + pks-common 单测 17/17。
3. ✅ golden 对在默认测试面（`tests/golden_dsqp_protocol_tests.rs` 8/8 +
   `tests/golden/` 4 基线）；**规范改动必红**由 drift 门承接（drift 3/3）。
4. ✅ 已由 plan37 S4 实现（`response_format="arrow"` + `data_arrow`，feature
   `payload_formats` 门控，JSON 默认 wire 不破）。
5. ✅ MCP 工具清单从宏 `all_operation_names()` 自动派生（`registry.rs`
   mcp_tools()）；plan35 对账钉死分层映射：§2.0 速查表 5 个路由面动作
   （query/transact/memory/watch/graph）↔ wire 原子族，drift 测试锁定。

**门 1-5 全部达成，plan35 收口。** 开放讨论题（§5）的缺省裁决见 §5 追记。

## 5. 开放讨论题（开工前需拍板）→ **落地裁决追记（2026-09-06）**

- **版本字段放哪** → **双落点**：`DsqpRequest.protocol_version` 一等字段
  （嵌入式/MCP/HTTP 全通道）+ HTTP `DSQP-Version` header（body 优先）——
  单一"握手一次协商"无法覆盖嵌入式直调与无状态 HTTP 两种形态。校验统一在
  executor dispatch 入口（副作用前）。
- **Arrow IPC 切换阈值** → plan37 S4 已答：**显式客户端声明**（`response_format="arrow"`），
  无自动大小阈值——保留"按响应大小自动切换"为未来选项。
- **错误码升格协议级** → 维持现状：错误码体系已在 spec §10.3 与
  `response_error_code.rs` 双侧覆盖（v1.6 四新码 + OPERATION_NOT_SUPPORTED
  统一），i18n 映射随 plan25 B2-2 S3 批推进，不另立文档。
- **TCK 预留** → `tests/dsqp_spec_drift_tests.rs` 即 TCK 雏形（spec↔代码
  双向对账 3 用例）；开源时可扩展为第三方实现符合性套件（解析 §2.0 表 +
  执行 golden 请求响应对），无需新立项。

## 6. 与讨论结论的一致性备忘

- "DSQP 与 SQL 是上下层不是左右手"——协议规范不得侵占表达层；
- "Arrow 是信封不是房间"——存储层零改动是硬约束；
- "标准是采纳游戏"——plan35 只做"具备被采纳资格"，不做"推广为标准"；
- "我们就是标准实现"——因此规范抽取必须从代码反向生成（宏即单一事实源），
  绝不允许文档与代码两套手工维护。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-common/src/protocol_types/mod.rs:1`
  - `crates/pks-common/src/protocol_types/operation/mod.rs:1`
  - `crates/pks-common/src/protocol_types/request.rs:1`
- **登记册 note**：代码实证：`transql`/`pks-pgwire`/`pks-ai` 多 crate DSQP 协议代码（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

