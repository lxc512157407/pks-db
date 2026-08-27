# DSQP v1.6 spec ↔ 实现差异矩阵（上线前对拍）——收口版

> 基准：`docs/dsqp.md` v1.6（2026-08-25 定稿 + ADR-039 工作树修订）
> 方法：新增 `tests/dsqp_spec_e2e_conformance_tests.rs`（20 测，走 `McpServer::call_dsqp`
> 全链路 = AI Agent 真实入口），失败项即差异；逐项判定 修复 / 已知偏差。
> **结果（2026-08-27）：20/20 全绿；9 处协议面断链全部修复；`cargo check --lib` 绿。**

## 一、修复的断链项（🔴→🟢，共 9 项）

| # | spec 条款 | 断链现状（修复前） | 修复落点 |
|---|----------|------------------|---------|
| F1 | §标准错误码体系：错误带结构化 error/retryable/error_code 信封 | `call_dsqp` 执行失败返回纯文本 `Err(String)`——MCP 工具面 JSON-RPC 化后 AI 拿不到 error_code，无法程序化分支（TABLE_NOT_FOUND 等 22 个标准码全不可达） | tools.rs:213 包装 `DsqpResponse::from_error` → 结构化信封（error_code 由 PksError 统一映射保留语义） |
| F2 | §10.3.16 meta 容器：意图声明经 MCP 面透传 | build_request_v2 不提取 meta——v1.6 意图闸门在 MCP/HTTP 协议面**整体断链**：毁灭性操作带 why 也被判缺戳。此前 v16_finalization_tests 直调 db.execute 绕过了此层，测试假绿 | tools.rs apply_dsqp_v15_fields 补 `serde_json::from_value::<RequestMeta>` 透传 |
| F3 | §四 分页响应：page/page_size/has_more 回显 | select 执行器从不填 page/page_size → dispatch_post has_more 三条件永假、分页契约字段全缺省。`ok_with_pagination` 构造器零调用方 | select.rs 分页路径回填 page/page_size（仅显式分页时；insert 无分页字段既有断言不动）；has_more 由既有 enrich 自动生效 |
| F4 | §2.1 `"mode": "upsert"` 字段形态 | 只认顶层布尔 `"upsert": true`；spec 形态落普通 Insert → 主键冲突报错 | tools_route.rs route_insert 同时识别 `mode=="upsert"` 与旧布尔 |
| F5 | §2.1 upsert 无 filters wire | upsert 执行器存在性判定只看 req.filters——spec 形态键在 data 里，filters 空 → 必走插入分支 → Duplicate key | insert.rs execute_upsert：filters 空时从 EntityDef 主键 + data 构造点查条件 |
| F6 | §2.5 pipeline 步骤 `"operation": "query"` | 内嵌步骤字符串经 FromStr 解析，不认识 spec 核心操作名 query → 整链必败 | operation.rs FromStr 增 `"query" => Select` 别名（内部执行面不变，仅为 spec 名收敛） |
| F7 | §2.6-2.8 memory/watch/graph 非 table 操作 | requires_table 强制 table + verify_entity_table 表存在校验 + storage 物理表缺失——spec wire 上这些操作本就不带 table，协议面整体不可用 | operation.rs requires_table 豁免 memory/watch 图族；dispatch.rs verify_entity_table 豁免 Observe/Subscribe/memory 族；agent_memory.rs remember 空 table 落懒建内部表 `__agent_memory`（已入 SYSTEM_TABLES 白名单，与前例 __pks_intent_policy 同构） |
| F8 | §2.7 graph 顶层参数 src/dst/node/weight | MCP 层不提取到 DsqpRequest 同名字段 → query_degree 必报 requires node | tools.rs graph 分支回填 req.src/dst/node/weight；query_degree 未建图改空结果语义（degree=0, exists=false，§零报错策略）而非 ENGINE_ERROR |
| F9 | §2.9 actuate 顶层 target/action/params | 执行器读 data.{action_type,target,payload}——spec 形态必报 target 缺失 | tools.rs actuate 分支映射 action→action_type、params→payload；target=internal+action=call 特判递归 call_dsqp（经 db.execute 全链路闸门，ADR-039 整链语义成立）；watch poll/stop subscription_id 并入 data |

## 二、记录为偏差/待办（不改行为）

| # | 条款 | 现状 | 处置 |
|---|------|------|------|
| D1 | §3.4 参数名 `query` vs `query_text` | spec 自身不一致：§3.4 表格写 `query`，快速开始与实现均用 `query_text` | 以实现主流用法为准，建议 S6 spec 回写统一为 `query_text`（plan37 S6 已有回写机制，可并入下批） |
| D2 | §10.3.11 trace_id 未携带时自动生成 UUID | 服务端仅回显请求携带值，无生成逻辑（grep 全仓无 uuid 注入点） | 已知偏差；补自动生成属小改动，建议与 D1 同批处理（需引入 uuid/getrandom 或复用现有 ID 生成器） |
| D3 | v1.6 rows_affected 口径 | 变更响应主信封无独立 rows_affected 字段；行数经 total/data.len 与审计 rows_affected 落账（saga/pipeline step_results 内有该字段） | 记录在案；是否升为主信封一等字段由 S6 spec↔实现对拍会决策 |

## 三、回归对拍结论（基线 = HEAD 200b43a7）

| 测试集 | 带我改动 | HEAD 基线 | 结论 |
|--------|---------|-----------|------|
| dsqp_spec_e2e_conformance_tests（新增） | **20/20 绿** | —（新文件） | 本次交付 |
| executor_dispatch_post_tests | 21/21 绿 | —（select/dispatch_post 改动直接相关域） | 无回归 |
| dsqp_operation_boundary_tests | 22/22 绿 | 同 | 无回归 |
| cov_r6_protocol_tests | 33/34 | 33/34（test_update_inc $inc 语义变更预存，commit 4d25c563 已记录的存量） | 无回归 |
| p0_core_tests | 65 过/46 败 | 同类失败：同事 AccessCtx.credential（pks-hooks JwtAuthHook WIP）导致 anonymous fail-closed 行为变化，种子数据插不进；非本批引入 | 预存，随 plan24 P0b 收口 |
| graph_boundary_tests | 14 过/25 败 | **完全一致 14/25**（stash 对拍实证） | 预存（BUG-24 文案漂移代际），非本批 |
| mcp_transaction_integration_tests | 30 过/3 败 | **完全一致 30/3**（同名同序 3 个 legacy 格式测试未跟上 plan37 legacy 分页物理删除） | 预存 |
| cargo check --lib | 0 error（1 pre-existing warning） | 同 | 验证门绿 |

> 注：HEAD 基线本身 pks-executor 编译即破损（dispatch.rs:261 AccessCtx.credential 字段 WIP 后主路径未跟上），本次工作树中该字段已由同事在 pks-hooks/src/lib.rs 补齐——p0 的 46 败是这一 WIP 链条的自然余波，归属 plan24 P0b 域。

## 四、上线前剩余事项

1. **D1/D2 小项收口**（trace_id 自动生成 + spec 参数名统一回写）——半日内工作量
2. **同事 WIP 域（plan24 P0b）收口后重跑 p0/graph/mcp_transaction 三组**——其 46+25+3 失败归属对方域，收口自然消失
3. e2e 套件纳入夜间回归（nightly_sf05 脚本追加一行即可）
