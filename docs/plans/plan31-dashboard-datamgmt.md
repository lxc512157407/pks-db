# Plan 31：Dashboard 数据管理工具化 — 上帝视角差距补全

> 立项 2026-08-22。定位：把 38 页 dashboard 从"AI 能力展示"补成**可日常使用的数据管理工具**。
> 三条输入：①不重复造轮子（后端已齐但 UI 缺的能力优先接线，不新造后端）；
> ②对标顶级数据库管理后端（Neon / Supabase / CockroachDB Console / Compass / DBeaver 的标配集）；
> ③2026 前沿思想（AI-native 已领先、local-first 补课）。

## 0. 资产盘点（先盘家底，避免重复造轮子）

### 后端已齐、只缺 UI/薄接线的（第一优先——纯接线收益）

| 能力 | 后端现状 | 缺口 |
|:---|:---|:---|
| RBAC 用户/角色 | `src/auth/rbac.rs` 全套（Role/Permission/RoleRegistry/builtin_roles，S23.1 已 fail-closed） | 无 `/api/roles` admin CRUD，无 UI 页 |
| ER 关系图 | `RelationGraph` 实体关系图已有；图谱浏览器有渲染力（react-force-graph-2d 在依赖里） | 无 schema 可视化页 |
| 慢查询洞察 | 慢查询阈值热调已有（plan26 3.5）+ QueryTracker 在追踪 | 无慢查询日志展示页 |
| RLS 行级安全 | `src/auth/rls.rs` + rls_mode 热调（plan26 2a） | 无策略管理 UI |
| 表 schema 详情 | `call_list_tables` 已返回每表 schema（tools_admin.rs:78） | Tables 页不展示 |
| 行内 CRUD | `update`/`delete` DSQP 协议已通（6c651570 刚修） | Browser 页无行内编辑/删行 |
| 会话/踢出/限流/审计 | plan26 3.4/3.7/审计线全有 | 已有 UI ✅ |

### 已领先的部分（不用做，保持）

- AI-native：Copilot（LLM+MCP tools 自动发现）、Agent Memory、向量/混合检索、Embedding 中心、图谱
- MCP server 本体就是数据库（/mcp rmcp 引擎）——2026 MCP 生态位天然占据
- 配置面：plan26 全量（分类热切换/生效可视化/快照/drift）

## 1. 对标顶级工具的标配集 → 差距判定

| 标配（Neon/Supabase/Compass/DBeaver 共有） | 我们 | 判定 |
|:---|:---|:---|
| 数据网格行内编辑/删行/复制 | ❌ 只读+插入 | **P0** |
| Schema 浏览器（字段/类型/索引/行数） | ❌ | **P0** |
| SQL 工作台 + 历史 + 收藏 | ❌ 无历史 | **P0**（历史走 IndexedDB） |
| 结果导出 CSV | ❌（导出 API 挂 datafusion feature 门） | **P0**（前端本地导出，不依赖 feature） |
| 用户/角色/权限管理 | ❌（后端全齐） | **P1** |
| 慢查询/性能洞察页 | ❌（阈值已有） | **P1** |
| ER 图 | ❌（后端+渲染力全齐） | **P1** |
| 备份恢复/监控/审计 | ✅ | 完成 |

## 2. 本地存储分层（IndexedDB 优化，2026-08-22 用户输入）

**原则：小配置留 localStorage，数据走 IndexedDB，服务端状态走 react-query。**

| 层 | 载体 | 存什么 |
|:---|:---|:---|
| 配置键值（<1KB，同步读） | localStorage（现状不动） | api key / perf 配置 / LLM 配置 |
| 本地数据（MB 级，异步） | **IndexedDB 新增** | 查询历史（千条：SQL+结果摘要+耗时+时间戳）、结果集快照（导出预览源）、schema 缓存（离线骨架降级） |
| 服务端状态缓存 | @tanstack/react-query（已在依赖）+ experimental persister 接 IndexedDB | 表列表/配置等 query 结果持久化 |

实现约束：`idb-keyval`（~600B）或手写 ~100 行 wrapper，**不引重库**；导出 CSV 从 IndexedDB 本地快照生成，不重查询。

## 3. 路线图

### 轮 1（P0，约 1 周）：数据管理底线
- 1.1 Browser 行内编辑/删行 ✅ 2026-08-23；复制行 ❌ 未实现（20260825 审计复核：Browser.tsx 零 copy/clipboard 代码，原 ✅ 系并入误记，实做仅编辑+删行）
- 1.2 Tables schema 详情（点表展开字段/类型；list_tables 数据源）✅ 2026-08-23
- 1.3 IndexedDB 基础设施（lib/localdb.ts：历史/快照/游标分页）✅（localforage 落地）
- 1.4 QueryEditor 查询历史 + 收藏（走 1.3）+ 结果导出 CSV（本地快照源）✅ 2026-08-23

**轮 1 交付记录（2026-08-23）**：
- 1.1/1.4 浏览器实测通过（行内编辑"已更新 1 个字段"、删行、历史/收藏/CSV、表展开 schema）。
- 1.2 后端薄接线：`call_dsqp` 内 actuate 管理子动作拦截器（tools.rs）——create_table/list_tables/
  drop_table/get_stats/backup|restore 直通 McpServer 既有 call_* 方法；破坏性动作强制
  confirm:"yes"（与 A74 语义对齐）；create_table 做了 table→table_name 参数适配。
  curl 全绿；anonymous fail-closed 回归完好。
- /dsqp 写路径断点修复：http_dsqp.rs 补 API key 身份注入（Authorization 头存在 →
  super_admin("api-key-holder")，与 /mcp 分支同一身份等价；via_principal 集群转发优先）。
  不注入则 Bearer 调用方以 anonymous 走 RBAC 闸门 DML 全拒。
- 1.2 schema 缓存新鲜度契约落地：服务端优先 + 写穿透；失败离线兜底并标注时间戳；
  create/drop 后 invalidateSchemaCache()。
- 1.4 Monaco 离线化三件套：QueryEditor loader.config({paths:{vs:'/vs'}}) +
  dashboard/scripts/copy-monaco.mjs（prebuild/predev 从 node_modules 派生 public/vs，
  gitignore 不入 git）+ http.rs `/vs/` 静态路由（不挂则落 SPA fallback 回 index.html）。
- 顺带修复：crypto.randomUUID 非安全上下文缺失（IAB http:// 环境）→ genId() 兜底。

### 轮 2（P1，约 1 周）：管理后端标配
- 2.1 RBAC 管理页（后端接线：`/api/roles` CRUD admin handler + RoleRegistry 读写；UI 角色列表/权限矩阵）✅ 2026-08-23（扩容为"用户与角色管理"整域落地，见下交付记录）
- 2.2 慢查询页（QueryTracker 数据源 + 阈值联动）✅ 2026-08-23（数据源落地为 SlowQueryLog 逐条环形日志，见下交付记录）
- 2.3 ER 图页（RelationGraph → force-graph 渲染）✅ 2026-08-23

**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：
- **范围扩容**：原计划只有"角色 CRUD 页"；实施时按用户拍板扩为完整用户管理域——
  per-user API Key + 密码登录双认证形态（用户拍板"两者都要"）、argon2 口令哈希（拍板）、
  集群裂缝走 WAL 复制（拍板，否决单机门控）。上帝视角评审 4 个🔴窟窿全部吸收修复。
- **数据层**：`__pks_users`/`__pks_credentials`/`__pks_roles` 三系统表（事实源）+
  UserRegistry 内存缓存（全局 OnceLock + epoch AtomicU64 懒重载）。三表进
  SYSTEM_TABLES 白名单 = 结构性安全：协议层拒一切外部 DSQP 访问，key_hash 不可读。
  顺手修掉 RoleRegistry 重启即丢的 latent bug（__pks_roles 回灌）。
- **WAL 复制层**：mcp/admin/auth_changes.rs submit 双路径（多节点 Raft Majority /
  单节点分支直写）；state_machine apply 端命中三表 DML 或 ACL op → bump epoch，
  Leader/Follower 都经此路径，改角色/禁用/吊销全集群即时生效。
- **认证链**：resolve_principal 三源（X-PKS-Session 实时刷新 > per-user Key 受限
  Principal > 全局 Key ≡ super_admin），三注入点（/dsqp、/mcp、协议端点统一门）；
  sm9_auth roles 改 UserRegistry lookup（闭 🔴-18.98，fail-closed 不变）；
  /api/auth/login 等时防枚举（dummy PHC 补跑）+ 限流 + 访问记录。
- **管理面**：/api/users、/api/users/{id}/credentials、/api/roles（变更类 B 类
  admin 门 + confirm + 审计 record_config_change）；吊销/禁用/改角色/删用户全联动
  kick_sessions。明文 API Key 仅创建时一次性返回。
- **前端**：Users.tsx（用户表/角色 chip/凭证弹层一次性 key/权限矩阵编辑）、
  Settings 账号登录区、api.ts X-PKS-Session 头（localStorage pks_session）、
  Sidebar"用户与角色"入口。tsc -b --force 零错误。
- **验证**：cargo check --lib 零错误零警告；分模块测试全绿（user_registry 7/
  auth_changes 2/auth 3/rbac 4/sm9 158/system_tables 3）；http_security 1 例
  pre-existing 失败（check_auth RFC6750 大小写不敏感 vs 测试断言，同事域，
  stash 基线验证确认非本轮引入）。
- **债务清单（§7 明确不做，后续轮次）**：ManageUsers/ManageRoles 的 RBAC 求值
  消费（管理面靠 admin_key 双轨——PostgreSQL 引导期同款）；pgwire per-user 密码；
  成员变更 propose 通道复用；cedar/zanzibar 插件；双节点 mini 集群 WAL 收敛
  实测（apply 链已有单测覆盖，环境限制记录在案）。

**轮 2.2 交付记录（2026-08-23）**：
- **数据源**：`SlowQueryLog` 逐条环形日志（默认 200 条，VecDeque+Mutex 覆盖最旧，
  total_slow 累计口径含已覆盖），`record_query_detailed` 内阈值判定入队——与
  executor 埋点（dispatch.rs execute() 外层，Ok/Err 都计）同一实例同一阈值，
  独立于 enable_logging 开关。记录不含请求体（敏感过滤值），只有
  finished_at_ms/latency_us/query_type/table/success/trace_id 最小字段。
- **管理面**：GET/DELETE `/api/queries/slow`（快照最新在前 + 清空；A 类只读
  观测重置，内存环形不落盘无 confirm）；阈值热调复用既有 PUT /api/monitoring。
- **前端**：SlowQueries.tsx——阈值热调（输入+应用，putMonitoring 联动）+
  统计行（生效阈值/保留 N/200/累计）+ 表名/操作类型过滤 + 记录表格 +
  清空（window.confirm）。
- **实测口径**（127.0.0.1:18321 持久目录）：curl 全链路（阈值 1ms 生效 →
  500 行批量 insert 1.49s 入队 + select 2.1ms 入队 + trace_id 透传回显）+
  浏览器页（3 条记录渲染、表名/类型过滤命中与空匹配、阈值 1→50ms 应用后
  生效值回显、清空 confirm→DELETE→count:0 累计保留）。runtime override
  重启回退基线 100ms 语义顺手验证。
- 单测：metrics.rs slow_query_tests 3 例（环形覆盖/阈值入队/清空保累计）已写，
  待编译窗口跑（见文末回归改期说明）。

**轮 2.3 交付记录（2026-08-23）**：
- **数据源**：GET `/api/schema/relations`——entity_graph（DashMap 全表）为节点
  （table + fields 摘要 name/type/PK/indexed）+ relation_graph.adjacency 出边
  （source/target/source_key/target_key），排序稳定输出。
  `PksDb::relation_graph()` 只读访问器（engine/mod.rs）。
- **前端**：EntityRelations.tsx——react-force-graph-2d 力导向图，nodeCanvasObject
  画表节点（roundRect + 表名 + 字段数），linkCanvasObject 画 source_key→target_key
  边标签，点击节点右侧展开字段清单（PK/IX 徽标 + 类型）。
- **实测口径**：curl（5 节点带字段摘要 + 1 边 ref_a→id）；浏览器（canvas 渲染
  像素采样定位节点 → 点击选中 plan31_slow_probe → 字段面板 4 字段全渲染）。
- **发现（不属本轮范围，记录在案）**：①create_table DSQP 面不透传 relations
  （tools_admin.rs `..Default::default()`），建表时无法声明外键——ER 边目前
  只能经 entity_graph.json 落盘文件注入；②测试目录脏重启后 bitcask namespace
  清单只含 __audit_log（pks.data），三系统表写路径报 NamespaceNotFound
  （PksError::BitcaskEngine 不匹配 is_table_missing 只认 TableNotFound/StorageError
  两变体），open.rs/crash_recovery 域同事活跃，留给存储侧跟进。

**轮 2.1 第 6 笔（bc6f1d9e，集成测试 + 敏感表拦截）**：
- **集成测试揭出的真缺口**：三表进 SYSTEM_TABLES 白名单后，J1 接缝修复使白名单表
  可被外部 Select（__audit_log 设计目标），`__pks_credentials` 的 key_hash 随之外读
  可读——"进白名单=结构性安全"的原设想方向反了，白名单的"放行建表"与"放行访问"
  是两件事。修复：新增 `CREDENTIAL_SENSITIVE_TABLES` 清单（与 IMMUTABLE_TABLES
  语义区分：不可变=限改不限读；敏感=**拒一切外部 DSQP 操作含读**），
  validate_request 在 op 判断之前统一拦截；管理面走内部 storage 扫描不经 DSQP。
- **tests/plan31_user_mgmt_tests.rs 7 场景**（--test-threads=1，全局单例模式：
  每测试 attach 新 db + 显式 reload_from_storage）：user key RBAC 即时生效
  （read_write 放→改 read_only 即拒→禁用即拒→anonymous fail-closed）、
  login-session 生命周期（改角色即时生效）、me+logout、凭证吊销联动、
  列表永不暴露 key_hash（安全不变量锁定）、敏感表外部 query+insert 全拒、
  未知用户 401。辅助：McpServer::db() pub 访问器（测试直调入口）。
- **验证口径**：7/7 绿 + cargo check --lib 零错误。protocol:: 单测回归改期
  （lib-test 全量重编按大任务内存口径，本机窗口不足；行为覆盖由
  dsqp_cannot_access_system_tables 集成测试承担），待编译窗口补跑。

**轮 2.1 第 7 笔（session 门放行，浏览器实测揭出）**：
- **缺口**：浏览器全链路实测（服务起在 127.0.0.1:18321）揭出——前端登录态只发
  X-PKS-Session 不发 Bearer，而协议端点门 `auth_pass_with_user_keys` 只认全局
  Key + per-user Key，登录后 dashboard 的 /dsqp、/sql 全 401（resolve_principal
  认 session 但门不认，优先级链断在门上）。
- **修复**：门加第三条放行路径——有效会话头（session_principal 实时刷新
  roles/enabled，禁用/吊销即时拒，与 resolve_principal 同一求值）。
- **浏览器实测结论（全通）**：设置页配全局 Key → 账号登录（browser_tester/
  read_only，"当前身份"渲染）→ 退出登录回到登录表单（session 吊销）→
  退出后全局 Key 态 Users 页完整加载（用户表 + 8 角色权限矩阵）。登录态下
  /dsqp 过门 ✓、敏感表外读被拒 ✓、read_only 写进 executor 参数校验 ✓。
- **管理面双轨确认（设计内）**：登录态（仅 session）访问 /api/users 仍 401——
  管理面门是裸 check_auth（只认全局 Key + B 类 X-Admin-Key），RBAC 求值消费
  是 §7 债务（PostgreSQL 引导期同款）。管理操作需退出登录回到全局 Key 态。

### 轮 3（P2，差异化）
- 3.1 RLS 策略管理 UI ✅ 2026-08-23（评估后收敛：模式档位已在配置页可管理，
  加专用下拉 + 档位说明；per-table tenant 列配置见下说明）
- 3.2 告警通知（慢查询/磁盘/错误率 → webhook，走 PksHook 插件范式）✅ 2026-08-23
  （首期落地：访问失败告警——auth_failed/rate_limited/denied 窗口计数 → webhook，
  见下交付记录；慢查询/磁盘维度接 MonitoringSystem 数据源，后续增量）
- 3.3 react-query persister 全局化 + 离线降级体验 ✅ 2026-08-23（用户拍板升级
  完整版：基建 + 全站迁移两笔提交 c4259238/4332b230，见下交付记录）

**轮 3.3 交付记录（2026-08-23，完整版）**：
- **基建**（c4259238）：queryCache.ts——IndexedDB persister（localforage
  react_query_cache store）挂 queryClient defaultOptions.queries.persister，
  所有 useQuery 自动持久化；buster v1（结构变更改字符串整体作废旧缓存）+
  24h maxAge + refetchOnRestore（回放后立即拉新，缓存只用于"先展示"）；
  staleTime 30s / gcTime 10min / retry 1。App.tsx 换单例 queryClient。
- **全站迁移**（4332b230）：22 页 35 查询点 on-mount load → useQuery。
  语义保持：编辑器型页面（Config/GPU/StorageTier/Cluster 配置 Tab/
  PerformanceTuning）不自动刷新防覆盖表单；轮询保留（Overview 5s/
  StorageTier 30s/Cluster 拓扑 5s/迁移任务 10s）；VectorIndex 维护统计
  按钮触发（enabled:false）。跨页共享键（foreign-stats/config/table-schemas）
  切页零重拉；登录/登出全局 invalidate。Tables 离线兜底契约保留
  （queryFn 内 localdb TTL 回退 + offlineAt 标注）。剩余 19 页为命令型
  操作页（无 on-mount 服务端读）无迁移面。
- 验证口径：tsc -b --force 零错误 + vite build 通过；浏览器离线回放/
  跨页去重实测合并进"一起验"批次（编译窗口后二进制重建）。

**轮 3.1 交付记录（2026-08-23）**：
- **评估结论**：RLS 在 PKS-DB 是两层——①全局档位 `security.rls_mode`
  （off/owner/strict，plan26 2a 已接 AtomicU8 热调，PUT /api/config 增量 diff
  即时生效）；②per-table 租户列 `RlsConfig.tables`（executor 字段，
  `with_rls_config` **生产路径零调用方**——config 无对应段、builder 不注入，
  纯测试用面）。UI 落点收敛在①：配置页 security 段 rls_mode 原是裸文本框。
- **改动**：Config.tsx FieldRow 对 security.rls_mode 渲染专用下拉（三档 +
  档位语义说明，镜像 owner_stamp.rs 三档注释）；前端校验词表已有（off/owner/
  strict）不变。tsc -b --force 零错误 + vite build 通过。
- **不做（记录）**：per-table 租户列管理 UI——数据源（RlsConfig）无配置面/
  持久化/热调链路，做 UI 就是空壳；等后端接 `[security].rls_tables` 配置段
  再做。`__pks_users.tenant_id` 已在建用户时可填（轮 2.1），档位调 owner 后
  生效路径完整。

**轮 3.2 交付记录（2026-08-23，代码完成待编译窗口验证）**：
- **插件**：`AlertWebhookHook`（hooks/adapters.rs，on_access 挂载点）——认证失败/
  限流/权限拒绝三类事件滑动窗口计数（Vec+Mutex 弹窗），达阈值（默认 10 次/60s）
  触发 webhook POST，冷却 300s 防风暴。计数纳秒级原子操作；投递在独立后台线程
  （SyncSender 队列容量 8，满即丢——告警可丢不可阻塞业务）。
- **SSRF 防护**：URL 复用 `net_guard::resolve_and_validate`（DNS 复检 + IP pinning），
  与 actuate webhook 同一防护面；HTTPS 走 reqwest（remote-embed feature，禁重定向），
  HTTP 走 std TcpStream（零依赖，手工 POST 与 actuate 同款）。
- **安装**：`build_hook_registry` 尾部按环境变量安装——`PKS_ALERT_WEBHOOK_URL`
  设置即挂载（未设 = 不存在，插件语义）；`_THRESHOLD`/`_WINDOW_SECS`/`_COOLDOWN_SECS`
  可选覆盖。主路径 import 零新增（use 在 if 块内）。
- **单测**：3 例已补齐落账（2026-09-06 补齐——原记录"与 metrics 3 例一起等
  编译窗口"未兑现，plan30-43 全量验证时发现补上）：阈值触发+冷却压制 /
  滑窗过期弹出 / URL 空=禁用态 on_access 不计数
  （`crates/pks-engine/src/hooks/adapters/alert_webhook.rs` alert_webhook_tests
  模块；metrics 3 例已于早前窗口跑绿，slow_query_tests 3/3 在册）。

**补遗（plan31 2.3 发现的落地修复）**：create_table DSQP 面透传 `relations`
数组（tools_admin.rs +70 行）——声明外键关联 → RelationGraph 出边，ER 图页
数据源可以直接建。key 必须是本表已声明字段（防手滑），target_table 允许前向引用，
access 三档 auto/explicit/private（默认 auto）。

## 4. 下一程规划（2026-08-23 上帝视角盘点，用户拍板"先还债再起新功能"）

盘点口径：对比经典数据库（PostgreSQL 参照系）+ 顶论思想（管道+横切面、
插件优先、AI 原生差异化）。所有"缺失"断言均经源码 grep 核验。

### 4.1 债务清单（先还，编译窗口放行后按序执行）

1. **编译验证门** ✅ 部分 2026-08-23（短暂窗口 50.2s 抢完）：三处 Rust 改动
   `cargo check --lib` 零错误；随后两笔提交落账（d9fd2839 relations 透传 /
   facd924a AlertWebhookHook）。**未完**：6 个新单测（metrics 3 + alert 3）+
   protocol:: 单测回归——lib-test 全量重编 ≈40GB 口径，窗口期间 free 35.5GB
   不满足门，继续等大窗口。
2. **二进制重建 + 浏览器实测**：新 dist（含 rls 下拉/persister/ECharts 七图）
   重嵌入；实测项：rls_mode 下拉热调、create_table relations → ER 图出边、
   告警 webhook 触发、慢查询/ER 图两页回归。**实测受阻**：本机 loopback
   网络栈故障（见 4.1.5），恢复后 dev server 直连 18321 即可先验前端
   （不必等二进制重建）。
3. **persister 完整版收尾**：基建已落（queryCache.ts：IndexedDB persister 挂
   defaultOptions + App.tsx 换 PersistQueryClientProvider 前只剩 Provider 确认）；
   全站 33 处 load 迁移 useQuery 降级为"新页面默认 useQuery、旧页面顺手迁"，
   不再单独立轮。
4. **既有发现跟踪**：bitcask namespace 脏重启丢失三系统表（open.rs/crash_recovery
   同事 WIP 域，只记录）；check_auth RFC6750 大小写 pre-existing 失败（同事域）。
5. **浏览器实测环境故障（2026-08-23 记录）**：ECharts 第一波实测时本机 loopback
   网络栈故障——pks-db 服务 LISTENING 但 connect 超时，独立 Python HTTP 服务
   同样连不通（隔离排除服务自身问题），free 内存 30GB 正常。判定为 rustc 满载
   （9.2GB）期间机器资源耗尽边缘症状；实测并入编译窗口后一起验批次
   （同批：rls 下拉/relations 出边/告警触发/persister 离线回放/ECharts 五图）。

### 4.2 新功能候选（债务清完后按此序）

- **P1 查询取消（kill query）**：慢查询页"能看不能杀"只做了半件事——cancel
  通道 + 慢查询页杀按钮，预估 0.5 天。性价比最高的止血阀。（需 Rust 侧改动，
  等编译窗口。）
- **P1 ECharts 仪表盘** ✅ 第一波 2026-08-23（b3776b9a，等编译窗口浏览器实测）：
  装 echarts 6.1.0（按需引入 echarts/core），EChart.tsx 轻量封装（深空主题
  对齐 tailwind 色板 + notMerge 防旧序列残留 + ResizeObserver）。概览页
  QPS 时序（前端 5s 采样 120 点 ring buffer，counter 回退防负值）+ 平均/
  P95/P99 延迟三线 + 存储分层饼图（与 StorageTier 页共享 storage-stats
  缓存键）；慢查询页耗时散点（时间×对数轴，成败两色）+ 小时×星期热力图，
  均随过滤器联动。tsc 零错误 + build 1578KB/gzip 469KB。
  **第二波** ✅ 2026-08-23（c1de06e7）：审计页操作分布环形图 + 事件时间线
  散点（表名过滤联动）；集群页节点请求量条形图（role 着色，单节点也渲染）。
  仅 +3KB（按需引入只补 BarChart）。**第三波** ✅ 2026-08-24（66eaba30）：
  存储分层页趋势采样图（30s×60 点，三线+迁移活动右轴柱）+ per-table
  堆叠分布图（Top 15）。+1KB。剩余候选：RAG 观测图（等 P2 后端接口）。
- **P2 RAG 质量观测（AI 原生差异化）**：召回率@k 曲线、embedding 覆盖率、
  Agent 检索延迟分布——HNSW/DiskANN/embedding 数据源已在，缺聚合展示面。
  预估 2~3 天。经典库没有的形态，顶论主战场。**评估结论（2026-08-23）**：
  召回率估计已在引擎层（engine_router/router_search.rs A28 UTune 滑窗 +
  utune_stats），但**无任何 API 暴露**（grep 核验：utune_stats 仅测试调用，
  executor/mcp 零消费）——需先加后端观测接口（编译窗口后），纯前端做会是
  空壳，不做。
- **P2 告警维度扩展**：AlertWebhookHook 第二期——慢查询/磁盘/错误率维度接
  MonitoringSystem 数据源（首期只有访问失败维度）。
- **P3 CBO 小步**：不追完整规划器——统计收集（ANALYZE：行数/NDV/区间直方图）
  + 基于 zone_map/学习型索引的代价估计 + join 顺序选择；EXPLAIN 展示出口
  已有（dispatch.rs:431 execute_explain 骨架在）。预估 1 周+。
- **P3 SQL 完整性**：窗口函数/CTE/递归——原生层无（grep 核验仅 datafusion
  可选 feature 有）；评估是否把 datafusion-integration 提为默认 feature
  而非自研 parser。

### 4.3 明确记录的经典库差距（未排期，防漏）

约束体系（UNIQUE/FK/CHECK 强制——现 relations 只声明不强制）；用户可建
二级索引（CREATE INDEX 面，现只有 seal 时 zone_map/indexed 标记）；
ALTER TABLE（在线 schema 演进）；RlsConfig.tables 的 [security].rls_tables
配置段接线（per-table 租户列管理 UI 的前置）。

### 4.4 已废弃/降级

- ~~3.3 persister 全站单独立轮~~ → 降级为顺手迁（见 4.1.3）。
- 3.2 慢查询/磁盘/错误率告警维度 → 顺延为 P2 扩展（见 4.2）。

## 4. 纪律红线（不变）

- 每子项独立 commit；pathspec 提交前 `git diff -- <file>` 核验
- dashboard 改动验证 `tsc -b`（--noEmit 假阴性已实证）+ `pnpm build`
- 涉及后端（2.1 admin handler）：改前双查 git status + tasklist；`cargo check --lib` 门
- 横切能力（3.2 告警）必须 PksHook 插件范式，不进主路径
- 不动同事 WIP 域；RBAC admin API 是新文件 + http.rs 单点挂载，冲突面小但改前双查
