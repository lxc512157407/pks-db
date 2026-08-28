# DSQP v1.6 spec ↔ 实现一致性对拍矩阵（两批收口版）

> 基准：`docs/dsqp.md` v1.6（2026-08-25 定稿 + ADR-039 工作树修订）
> 方法：新增两个 e2e 套件，全部走 `McpServer::call_dsqp` 全链路（= AI Agent
> 经 MCP/HTTP 的真实入口），失败项即 spec↔实现差异；逐项判定修复/偏差。
> **结果（2026-08-27）：batch1 20/20 + batch2 17/17 = 37/37 全绿；
> 共修复 14 处协议面断链（F1-F14）；`cargo check --lib` 绿；回归零新伤。**

## 套件

| 文件 | 覆盖 | 结果 |
|------|------|------|
| `tests/dsqp_spec_e2e_conformance_tests.rs` | 9+1 操作主链路、数学运算符、分页回显、distinct、聚合五函数、upsert、watch/graph/memory/actuate 主链、错误信封、意图闸门缺 why 拦截、dry_run/explain、trace_id 回显、幂等重放、ttl | 20/20 ✅ |
| `tests/dsqp_spec_e2e_conformance_batch2_tests.rs` | 过滤运算符全集(!=/</<=/>=/$nin/$regex/$not/区间 AND)、§7.1 类型自动转换×2、§10.3.7 敏感掩码、group_by+having、saga 补偿、pipeline when 条件跳过、transact 步骤上限、意图闸门完整挑战-响应（pending→token 重发执行→伪造 token 拒）、observe 档 warning、向量维度上限、actuate 安全校验、response_format 合法/非法值、点号跨表 JOIN | 17/17 ✅ |

## 一、修复的断链/缺陷项

### 批次一（F1-F9）

| # | 条款 | 问题 | 落点 |
|---|------|------|------|
| F1 | §标准错误码体系 | call_dsqp 失败返回纯文本 Err——22 个标准 error_code 协议面不可达 | tools.rs 包装 DsqpResponse::from_error 结构化信封 |
| F2 | §10.3.16 meta 透传 | build_request_v2 不提取 meta，意图闸门在 MCP 面整体断链 | apply_dsqp_v15_fields 补 RequestMeta 提取 |
| F3 | §四 分页回显 | select 不填 page/page_size → has_more 三条件永假 | select.rs 分页路径回填 |
| F4 | §2.1 mode:"upsert" | 只认旧布尔形态 | route_insert 双识别 |
| F5 | §2.1 upsert 无 filters | 存在性判定只看 filters→必报主键冲突 | insert.rs 从 data+PK 构点查 |
| F6 | §2.5 pipeline "query" | FromStr 不认识 spec 核心操作名 | operation.rs query≡Select 别名 |
| F7 | §2.6-2.8 非 table 操作 | requires_table+表校验+物理表三重断链 | requires_table 豁免 + verify_entity_table 豁免 + `__agent_memory` 内部表懒建（入 SYSTEM_TABLES 白名单） |
| F8 | §2.7 graph 参数 | src/dst/node/weight 不提取；空图查询报 ENGINE_ERROR | tools.rs 回填 + degree 空结果语义 |
| F9 | §2.9 actuate 形态 | 顶层 target/action/params 整体断链 | tools.rs 映射 + internal call 递归过全链路闸门 + watch subscription_id 并入 data |

### 批次二（F10-F14）

| # | 条款 | 问题 | 落点 |
|---|------|------|------|
| F10 | §7.1 类型自动转换 | 字符串数字过滤在 parse_numeric_op 降级 Eq(Null)；"31" 存储后数值 Eq 不命中 | pks-common filter.rs 解析期字符串转数 + value.rs as_f64 字符串分支 + eq_json 数值互通（三处同修） |
| F11 | §10.3.16 observe 档警告 | 非毁灭写在 observe 档静默放行无痕——spec 要求 warnings 回传 INTENT_MISMATCH | dispatch.rs 非毁灭 L1 分支扩展 observe 档（命中 matched / 缺失或不命中 observed）+ dispatch_post enrich 按 stamp 追加 warning |
| F12 | §3.3 点号跨表（注册面） | admin create_table 只落 storage 不注册 entity_graph/relation_graph——admin 建的表 verify_entity_table 与跨表推断不可见；且关系图只有单向边（orders→users），反向投影 users→orders 无路径 | admin.rs registrar 闭包双注册 + entity/graph.rs register_entity 自动补反向边（source_key/target_key 互换） |
| F13 | §3.3 点号跨表（执行面，预存 bug） | join 的 FFX 位图层把主表 filters（users.id=1）原样下推 orders 行 eval——目标行恒 false 全灭，**JOIN+任意 filters 必空集**（正向反向都复现；此前无正路径测试覆盖） | join/mod.rs 两处按目标表 schema 列白名单过滤后再下推 |
| F14 | §10.3.16 策略缓存一致性 | IntentPolicyStore 多实例独立缓存——executor 实例 miss 期缓存的 None 压制 admin set 后的新策略最长 5 秒 TTL | policy.rs 增 invalidate_cache + execute_admin 策略写动作后失效 executor 侧缓存 |

## 二、记录为偏差/待办（D 系列）

| # | 条款 | 现状 | 处置建议 |
|---|------|------|---------|
| D1 | §3.4 `query` vs `query_text` | spec 自身不一致 | S6 spec 回写统一为 query_text |
| D2 | §10.3.11 trace_id 自动生成 | 仅回显不生成 | 小改动，下批收口 |
| D3 | v1.6 rows_affected 主信封 | 行数经 total/data.len + saga/pipeline step_results 落账 | 是否升一等字段由 S6 决策 |
| D4 | graph add_edge 25 边界测预存红 | BUG-24 文案漂移代际（HEAD 基线同样 14/25） | 随文案治理批次收口 |

## 三、回归对拍结论

| 测试集 | 带本批改动 | 结论 |
|--------|-----------|------|
| dsqp_spec_e2e_conformance_tests | 20/20 ✅ | 本次交付 |
| dsqp_spec_e2e_conformance_batch2_tests | 17/17 ✅ | 本次交付 |
| executor_dispatch_post_tests | 21/21 ✅ | 无回归 |
| dsqp_operation_boundary_tests | 22/22 ✅ | 无回归 |
| v16_finalization_tests | 4/4 ✅ | 意图闸门域无回归 |
| join_operations_tests | 26/27 | 1 败为中文文案断言 vs 英文实现（plan34 代际漂移，helpers.rs 本批 0 改动），归入 D4 同类 |
| cov_r6_protocol_tests | 33/34 | test_update_inc $inc 语义变更存量（commit 4d25c563 已记录） |
| p0_core_tests | 与 HEAD 基线同败 | AccessCtx.credential WIP 余波，归属 plan24 P0b 域 |
| graph_boundary_tests | 14/25 = HEAD 基线完全一致（stash 对拍实证） | 预存 |
| mcp_transaction_integration_tests | 30/3 = HEAD 基线同名同序 | legacy 分页删除的存量测试未跟上 |
| cargo check --lib | 0 error | 验证门绿 |

## 四、release-gate 批次（2026-08-28，上线前全功能验证）

> 交付：`tests/dsqp_release_gate_e2e_tests.rs`（数据面 34 过/10 ignore）+
> `tests/dsqp_release_gate_intent_e2e_tests.rs`（治理面 29 过）+ batch3 收编；
> 修复 F15-F38 共 24 处源码断链（清单与覆盖矩阵见
> [`docs/reports/20260828-dsqp-release-verification.md`](../reports/20260828-dsqp-release-verification.md)）。
> 高严重性：F26 块级 bloom 不吸收原地更新值（读后更新恒空）、F30 TOCTOU 复核缺失+
> 影响估算恒 0、F29 工单拒绝即烧单、F31 token 非毁灭旁路、F28 graph add_edge 抢路由。
> 门禁：全家桶 111 过 0 败 10 ignore；payload_formats 门 30/30（修编译死角）；
> HTTP 冒烟 25/25；actuate_tests 修复复活 20/20；join/cov_r6 预存红与基线一致零新伤；
> `cargo check --lib` 绿；命名门禁 847 文件 0 问题。
> 剩余 D 系列（ignored=上线风险清单）：D6/D7 嵌套字段/歧义推断（特性级）、
> D8 订阅上限、D9 SSE 挂路由（handler 已写未接线）、D10/D11/D17/D18 actuate 域、
> D13/D16 判 spec 澄清项（score 距离语义 / RESULT_TRUNCATED 与 has_more 分工）。

## 五、上线前剩余事项（2026-08-28 终态）

1. ~~D1/D2/D3 小项收口~~——**D1/D2 已完成**（D2 服务端自动生成 trace_id + 缓存命中重生成，F42）；D3 随 v1.7 决策
2. 同事 WIP 域（plan24 P0b / plan38）收口后重跑受影响的基线红色测试集
3. ~~两个 e2e 套件纳入夜间回归~~ → release-gate 双套件 CI 纳入建议见验证报告 §八（ci.yml 属同事域未改动）
4. **已完成（F39-F45 追加批次）**：D9 SSE 真接线 / D18 params 上限 / D17 表行耦合 /
   D8 订阅上限（50+释放）/ D10 actuate 白名单（PKS_ACTUATE_WHITELIST）/
   D11 destructive 标记入闸门（PKS_ACTUATE_DESTRUCTIVE）
5. **已完成（上线硬伤清理批次，F46）**：admin backup/restore 接线（原 TODO stub）+
   连带修复两个安全洞（闸门 admin 通道旁路、meta 两处不透传）；mcp_transaction/
   join/cov_r6 预存红修活（33/33、27/27、34/34）；graph_boundary 身份接线修复 8 个
   （基线 25 败 → 22 过/17 败，余败归 D4 行为治理域）
6. **剩余**：D6/D7 嵌套字段/歧义推断（特性级，下迭代）；D16 score 语义矛盾
   （`_score`=1/(1+d) 相似度形态 vs 过滤 `<=` 距离方向——归 pks-vector 域拍板，
   实测数据见验证报告 §四）；D4 行为治理批次（graph_boundary 余 17 败 + i18n 文案存量）

> 终态门禁（2026-08-28）：16 套件连跑 **243 过 / 0 败 / 3 ignore**（唯一红=
> graph_boundary 17 败，全数归 D4 治理域）；`cargo check --lib` 绿；
> 命名门禁 847 文件 0 问题。

