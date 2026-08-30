# 安全审计准备包（上线门 §安全审计）

> 2026-08-30 · 供外部审计/等保测评快速进入战场用
> 原则：每条结论带 `file:line` 可独立复核（AUDIT-SOP 铁律 1）；三线日志
> 讨论先分线（铁律 8）；本文档只做"面-防线-证据"对齐，不做漏洞断言。

## 一、攻击面清单（入口 × 认证 × 鉴权）

### 网络入口（3 条）

| # | 入口 | 监听 | 默认绑定 | 认证 | 证据 |
|---|---|---|---|---|---|
| A1 | HTTP API（DSQP/SQL/admin/静态面） | `TcpListener::bind` | `--server` 指定（例 `127.0.0.1:3000`，http.rs:21 用法注释） | 三层：全局 API Key → per-user Key → SM9 签名 | http.rs:219；http_security.rs:88 `check_auth`、:141 `verify_api_key`、:206 `auth_pass_with_user_keys`；sm9_auth_middleware.rs:65 `authenticate`、:131 `verify_request` |
| A2 | pgwire（PG 协议兼容） | `TcpListener::bind(&cfg.addr)` | **`127.0.0.1:7432` 仅本机**（serve.rs:13、:25） | PG 协议认证链 | crates/pks-pgwire/src/serve.rs:46 |
| A3 | MCP 工具面（`call_dsqp`） | 进程内/经 A1 暴露 | — | 随 A1；另有操作白名单 `PKS_MCP_ALLOWED_OPS` | tools.rs:40-52 环境变量白名单 |

### 进程内/部署面（2 条）

| # | 面 | 风险 | 现有约束 |
|---|---|---|---|
| A4 | 嵌入式库形态（PksDbBuilder） | 无网络认证链，DML 直达 | `with_hooks` 未注入则 leader_dml 跳闸门（builder.rs:258、:444 注释明示）——**嵌入式免认证是设计选择**，审计时按部署形态分论 |
| A5 | Admin 操作面 | 毁灭性操作（drop/backup/restore） | 三层意图闸门（标签匹配→影响预计算→审批，dispatch.rs:489 `check_intent_gate`）+ pending_confirmation/confirm_token（ADR-039：TOCTOU 临界区、一次性原子消费、TTL 5min） |

### 输入处理面（重点 fuzz 覆盖）

- SQL 解析：sql_parse_fuzz（fuzz/，同事在跑）
- WAL 解码：wal_decode_fuzz
- bitcask 记录：bitcask_record_fuzz + pax 格式 proptest（pax_format_fuzz_tests.rs）
- HTTP 注入面：http_attack_tests.rs / mcp_audit_backup_attack_tests.rs（攻击测试在库内）

## 二、防线矩阵（防线 → 机制 → 挂载点/证据）

写路径防线序（对应架构 §写数据流①~⑧）：

| 层 | 防线 | 机制 | 证据 |
|---|---|---|---|
| ②认证前 | 访问记录（凡到即记，含失败/拒绝） | `AccessLogHook`(on_access) | crates/pks-engine/src/hooks/adapters.rs |
| ②认证 | 三通道：全局 Key/per-user Key/SM9 签名（会话跳过逐请求配对） | `check_auth` + `verify_api_key` + sm9 middleware | http_security.rs:88/:141；sm9_auth_middleware.rs:65 |
| ③闸门（WAL 前，Leader） | 权限/新鲜度（RBAC fail-closed：匿名仅 Select） | `AuthzHook`·`FreshnessHook`(before_gate) | remote_backend.rs:728 起 hook_registry 前置；plan34 台账 614c28b0 |
| ③b 意图闸门 | 毁灭性操作三层判定 + 挑战-响应 | `check_intent_gate` | dispatch.rs:489 |
| ④WAL 前后 | 落盘承诺边界（只记被接受的写） | `before_wal`/`after_wal` | remote_backend.rs:65/:444 |
| ④b 审计 | Old/New Value + SM3 链（WORM） | `AuditValueHook`(after_wal) | adapters.rs；audit_table.rs |
| ⑤攒批/Raft | on_batch 可失败钩子 | `RaftFlowHook` | adapters.rs |
| ⑦apply | 节点前后钩子 | `AuditNodeHook`(after_node) | adapters.rs |
| 横切 | 会话生命周期（TTL 1h/24h 上限，防无限增长） | SessionStore 过期清理 | http_session.rs:14/:110 |
| 横切 | 分页防大结果集（默认 20、上限 10000、offset≤1M） | apply_pagination | tools.rs:564-598 |
| 横切 | legacy 参数拒绝（limit/offset 见到即拒） | plan37 §4 | tools.rs:567 |
| 横切 | SQL 注入面：DataFusion 解析层拒多语句 + catalog 隔离 | AUDIT-SOP 铁律 2 案例已核验 | docs/AUDIT-SOP.md |
| 横切 | 国密套件（SM2/3/4/9，SecureRecord seal/open） | crypto-gm feature | storage_config.rs:44 起 |

## 三、已知待修项（审计前须知，防重复统计——铁律 9）

| 项 | 级别 | 状态 | 出处 |
|---|---|---|---|
| PAX tombstone 无回收（churn 内存无界） | 🔴 | 已归因待修（内存安全，非攻击面） | docs/issues/pax-block-tombstone-no-reclaim.md |
| RBAC fail-closed 后 11 个旧测试红（anonymous lacks permission） | 🟡 | 待语义裁定（测试断言 vs 产品语义，不代拍） | docs/reports/libtests_20260830.md |
| crypto-gm 未开时 5 个 secure 测试红 | 🟡 | 口径问题（feature off 属预期降级） | 同上 |
| lib-test 编译红 4 处（S5 拆分 import 未随迁） | 🟡 | 归 S5 收尾 | 同上 |
| 根目录遗留 q18_*.tmp 触发铁律 28 钩子 | ⚪ | 归属他人待清理 | .trae/rules/project_rules.md |

## 四、审计建议路径（给外部审计者）

1. 先读 `docs/AUDIT-SOP.md`（九条铁律，含历史翻车案例）与本文档
2. 数据安全议题**先分三线**（访问记录/WAL/审计）再下结论
3. 嵌入式（A4）与网络（A1-A3）形态分开评级——免认证是嵌入式设计选择
4. churn 内存问题已知在册（第三节），勿重复立项；其余面欢迎新发现
