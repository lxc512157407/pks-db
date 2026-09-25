# 哈希审计链失效引用考古报告（BATCH-46 ⑤轮，2026-09-25）

> 性质声明：候选映射为**线索性**（日期窗口 + 主题 bigram 重叠），非证明；
> 每条需人工确认后方可替换文档引用。底账（121 条原始清单）见
> `HASH-CHAIN-116-ARCHAEOLOGY.md`。

## 4d25c563
- 文件：plans/dsqp-v16-conformance-gap-matrix.md
- 摘录：| cov_r6_protocol_tests | 33/34 | test_update_inc $inc 语义变更存量（commit 4d25c563 已记录） |
- 候选 f452f6db（2026-07-15，重叠 45%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 d5ff0c68（2026-09-20，重叠 38%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 6969b8b1（2026-09-20，重叠 38%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## c9923435
- 文件：plans/plan24.md;plans/plan29-streaming-execution.md;plans/plan38-policy-observability-delegation.md
- 摘录：> `c9923435`**（JWT/OAuth Token 面，JwtAuthHook 插件式）；**P1 轨 B =
- 候选 98707a35（2026-08-27，重叠 57%）：feat(plan24): P0b JWT/OAuth Token 面——插件式 JwtAuthHook + __pks_identity_map + RS25
- 候选 d5ff0c68（2026-09-20，重叠 19%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 b03a53c9（2026-09-19，重叠 16%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## ee51bcd2
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。
- 候选 8a492201（2026-08-27，重叠 29%）：docs(plan38): 立项--plan24 P2 收官三件套（policy EXPLAIN / identity EAV 委派 / 条件脱敏）
- 候选 1f668a31（2026-08-27，重叠 18%）：feat(plan38): S1 policy EXPLAIN--explain=true 回放安全管道决策树
- 候选 c3fc9c20（2026-09-16，重叠 16%）：fix(datafusion): 跨类型 IN 计划级短路——analyzer type_coercion 对 InSubquery 直接抛 cast erro

## 669993fa
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。
- 候选 8a492201（2026-08-27，重叠 29%）：docs(plan38): 立项--plan24 P2 收官三件套（policy EXPLAIN / identity EAV 委派 / 条件脱敏）
- 候选 1f668a31（2026-08-27，重叠 18%）：feat(plan38): S1 policy EXPLAIN--explain=true 回放安全管道决策树
- 候选 c3fc9c20（2026-09-16，重叠 16%）：fix(datafusion): 跨类型 IN 计划级短路——analyzer type_coercion 对 InSubquery 直接抛 cast erro

## 536b956b
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。
- 候选 8a492201（2026-08-27，重叠 29%）：docs(plan38): 立项--plan24 P2 收官三件套（policy EXPLAIN / identity EAV 委派 / 条件脱敏）
- 候选 1f668a31（2026-08-27，重叠 18%）：feat(plan38): S1 policy EXPLAIN--explain=true 回放安全管道决策树
- 候选 c3fc9c20（2026-09-16，重叠 16%）：fix(datafusion): 跨类型 IN 计划级短路——analyzer type_coercion 对 InSubquery 直接抛 cast erro

## 035344d6
- 文件：plans/plan25.md;plans/plan34-workspace-crate-split.md
- 摘录：| B2-1★ | **恢复回归编译（默认不移出）**，分两路：① `tests/bughunt/` 51 个 → 迁回 src/ 原模块（git mv 回 + 恢复 `#[cfg(test)] mod` 声明 + **改语义名**）；② `tests/audit_archive/` 87 个集成式 → `[[test
- 候选 f452f6db（2026-07-15，重叠 26%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 eb38dd43（2026-09-19，重叠 20%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 078529ba
- 文件：plans/plan25.md;plans/plan34-workspace-crate-split.md
- 摘录：| B2-1★ | **恢复回归编译（默认不移出）**，分两路：① `tests/bughunt/` 51 个 → 迁回 src/ 原模块（git mv 回 + 恢复 `#[cfg(test)] mod` 声明 + **改语义名**）；② `tests/audit_archive/` 87 个集成式 → `[[test
- 候选 f452f6db（2026-07-15，重叠 26%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 eb38dd43（2026-09-19，重叠 20%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 6ce52a04
- 文件：plans/plan25.md
- 摘录：| B2-2 | 错误消息多语言迁移：错误码枚举（`PksError::code()`，S1 ✅ 已随 6ce52a04 入库）→ 生产串英文化 → zh_CN 目录 → **断言改错误码**（97 活跃 + 恢复回归的归档区） | ✅ 方案 A 已确认；✅ S2 盘点完成（488 串/113 文件，mcp 域 47 
- 候选 c473af06（2026-08-28，重叠 15%）：i18n(mcp): defer 域解禁批--生产中文 format! 5 串英文化 + zh_CN 目录补录

## 6bb96567
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **0.1 dashboard 嵌入接线** ✅ `6bb96567`：build.rs `gen_dashboard_manifest` 动态枚举 dist（Vite hash 名适配）→ `http_static.rs` serve_asset/serve_index + SPA fallback（`is_sp
- 候选 f452f6db（2026-07-15，重叠 47%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 47%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 42%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## fabd0a3a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **0.2 storage stats/test 接线** ✅ `fabd0a3a`：handler 已存在（`src/mcp/admin/storage.rs:98/:210`），补 `admin/mod.rs` 声明 + http.rs 路由。
- 候选 f452f6db（2026-07-15，重叠 34%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 da3b5ef2（2026-09-20，重叠 34%）：feat(batch-4c-1): idx v3 bloom 读侧消费链闭合——侦察发现写侧实生成已就位(pax_stream build_bloom_bitm
- 候选 b03a53c9（2026-09-19，重叠 34%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## d5289c79
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **1.2 apply_config 增量 diff 应用** ✅（随 `d5289c79` 入库）：diff 新旧快照只调变化字段的 setter；部分失败收集返回 partial 报告（已应用清单+失败原因），不再 `?` 早退；`revert_failed_fields` 失败字段回退旧值。
- 候选 6969b8b1（2026-09-20，重叠 31%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 d5ff0c68（2026-09-20，重叠 25%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3

## aa60286a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2a `security.rls_mode` → `set_rls_mode` ✅ `aa60286a`（B 类全管控链路：权限门+审计随 1.3/1.4 复用，engine 层只生效）；~~batch_buffer_kb~~（已降级 C，见§2——实际消费者是 CAMAL 自适应调优器，静态热切换与 tuner 
- 候选 b03a53c9（2026-09-19，重叠 32%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 f452f6db（2026-07-15，重叠 29%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 d5ff0c68（2026-09-20，重叠 26%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3

## d4599898
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2c semantic_cache.max_entries ✅（源码随 `d4599898`、测试 `4fd715fa`）：`MAX_ENTRIES_RUNTIME` 原子覆盖（0=回落 λ-Tune 调参基线——store/search.rs 每次搜索刷 set_max_entries，静态热切换会被覆盖，故取覆
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 24%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b03a53c9（2026-09-19，重叠 24%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## 4fd715fa
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2c semantic_cache.max_entries ✅（源码随 `d4599898`、测试 `4fd715fa`）：`MAX_ENTRIES_RUNTIME` 原子覆盖（0=回落 λ-Tune 调参基线——store/search.rs 每次搜索刷 set_max_entries，静态热切换会被覆盖，故取覆
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 24%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b03a53c9（2026-09-19，重叠 24%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## e85a4aa5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2d security 段 B 类其余项 ✅ `e85a4aa5`（**前置核验改判 C 类**：tls_min_version 零消费——TLS 服务端未实现；actuate_whitelist 运行时零读取点；key_zeroize 由 zeroize crate 编译期决定。热改从静默 unwired 升级为
- 候选 f452f6db（2026-07-15，重叠 29%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 27%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 26%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 03c3d9d5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2e learning 段 ✅ `03c3d9d5`（核验：纯预留——TransqlEngine/UnifiedLearner 构造硬编码默认值，5 个学习率字段无消费点。engine unwired 文案改 reserved；Config.tsx 标注；PerformanceTuning 新增"检索侧读参数"卡片
- 候选 af6fc8db（2026-08-22，重叠 29%）：feat(dashboard+config): 2e learning 预留标注 + PerformanceTuning 读侧参数卡片（plan26 2e）
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 23%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## bd9abb34
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.1 ✅ `GET /api/config/effective`：生效值 + 来源层（default/toml|env/runtime 三层合并；ConfigHierarchy 的 instance/table 零运行时消费，诚实返回空并 note 说明）——bd9abb34；fields 为扁平点路径键（如 `
- 候选 f452f6db（2026-07-15，重叠 37%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 b03a53c9（2026-09-19，重叠 31%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 6969b8b1（2026-09-20，重叠 31%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## cad284c5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.2 ✅ Config.tsx 来源徽标 + runtime 覆盖警告——cad284c5；FieldRow/NestedField 渲染 SourceBadge（三色+title），runtime_overrides 非空时顶部警告条"原子覆盖压制配置基线与自适应调参，重启后回落"；加载失败静默降级
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 27%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 d5ff0c68（2026-09-20，重叠 23%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3

## 8048874a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.3 ✅ 集群 nodes 拓扑管理——前置核验定案：Raft 成员无运行时变更 API（build 时固化）→ 拓扑/身份/rf/mode/enabled/cdc/cache 六组 **C 类明确拒绝**（class-C 错误+回退，假热切换清零）；auto_split/auto_scale/threshold
- 候选 f452f6db（2026-07-15，重叠 32%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 761927b3（2026-08-22，重叠 27%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 6969b8b1（2026-09-20，重叠 25%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## 3b75778f
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.4 ✅ 限流：RateLimiter window/max_requests 原子覆盖（0=回落 [rate_limit] 段基线，max_clients/cleanup 构建期定死）+ PksConfig [rate_limit] 段 + GET/PUT /api/limits（GLOBAL_LIMITER 
- 候选 e884beb3（2026-08-22，重叠 40%）：feat(mcp): 3.4 限流热调——window/max_requests 原子覆盖 + GET/PUT /api/limits（plan26 3.4）
- 候选 f452f6db（2026-07-15，重叠 34%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 32%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 7811db67
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.5 ✅ 监控：MonitoringSystem slow_query_threshold_ms 原子覆盖（0=回落基线；enable_* 与 logger/tracer 构建绑定不热调）+ GET/PUT /api/monitoring + Overview 内联面板——7811db67
- 候选 4cd85d7a（2026-08-22，重叠 45%）：feat(mcp): 3.5 监控配置热调——slow_query_threshold_ms 原子覆盖 + GET/PUT /api/monitoring（pl
- 候选 f452f6db（2026-07-15，重叠 40%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 761927b3（2026-08-22，重叠 36%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at

## e4bb43c4
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.8 ✅ hook 挂载只读视图：`GET /api/hooks`（hooks 数组 + 10 挂载点静态表 MOUNT_POINTS，before_gate 唯一可短路）——后端 e4bb43c4 + Settings 钩子面板（count 徽标 + 插件 chips + 挂载点折叠）——前端 614020fc
- 候选 632fb2a2（2026-09-20，重叠 24%）：feat+fix(batch-4c-2): 类型-编码矩阵 roundtrip(附录 E 验收)+两真违约修复——8 测:整数族(窄域 forbp/宽域 fix
- 候选 b03a53c9（2026-09-19，重叠 21%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 f452f6db（2026-07-15，重叠 21%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## 614020fc
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.8 ✅ hook 挂载只读视图：`GET /api/hooks`（hooks 数组 + 10 挂载点静态表 MOUNT_POINTS，before_gate 唯一可短路）——后端 e4bb43c4 + Settings 钩子面板（count 徽标 + 插件 chips + 挂载点折叠）——前端 614020fc
- 候选 632fb2a2（2026-09-20，重叠 24%）：feat+fix(batch-4c-2): 类型-编码矩阵 roundtrip(附录 E 验收)+两真违约修复——8 测:整数族(窄域 forbp/宽域 fix
- 候选 b03a53c9（2026-09-19，重叠 21%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 f452f6db（2026-07-15，重叠 21%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## 3a996853
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ GPU 阈值补 scan_bytes/reduce（3a996853：setter 扩 2 参 + GET/PUT/回显透出，Gpu.tsx 动态渲染自动跟上）
- 候选 49666328（2026-08-22，重叠 32%）：feat(admin): GPU 阈值端点补 scan_bytes/reduce 两字段（plan26 4.1）
- 候选 f452f6db（2026-07-15，重叠 26%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 24%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 3d314712
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ EmbedPlayground 内联 embed.cache/fallback 折叠配置区（3d314712：读 GET /api/config · 存 PUT /api/config；apply_config_diff 补 embed unwired 臂消除静默假热切换）
- 候选 f452f6db（2026-07-15，重叠 33%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 30%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 b7426f88（2026-09-20，重叠 26%）：feat(batch-3c): VECTOR 帧(enc 12,§4.3.3)写侧+读臂全链路——f32 平铺首版。写侧 try_vector_raw(dim 

## 90f99279
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ Settings 服务端启动参数只读面板（90f99279：GET /api/system/env 8 项 bool 化 + 表格面板）
- 候选 2cf9fa2b（2026-08-22，重叠 36%）：feat(dashboard): Settings 服务端启动参数只读面板（plan26 4.3）
- 候选 f452f6db（2026-07-15，重叠 28%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 761927b3（2026-08-22，重叠 28%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at

## d7ef494c
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- `GET /api/audit` 收编 admin::audit 移出 datafusion-integration 门（d7ef494c）
- 候选 21814227（2026-08-22，重叠 67%）：refactor(admin): handle_audit_list 收编 admin::audit——移出 datafusion-integration fe
- 候选 fcd858dd（2026-08-21，重叠 40%）：fix(datafusion): 修复 sql-full feature 盲区编译错——copy_engine 残留 .await（acquire_write_
- 候选 f452f6db（2026-07-15，重叠 40%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## 201e425f
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **审计落表三处静默断链**（201e425f）：① builder 路径（open_path/open_memory）audit_manager 从不 attach_storage → 全部审计只打 debug 日志不落表（注释撒谎："传入 from_components attach storage"从未发生）
- 候选 761927b3（2026-08-22，重叠 70%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 f452f6db（2026-07-15，重叠 40%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 b03a53c9（2026-09-19，重叠 36%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## cb0dba82
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 测试 fixture 修复（cb0dba82）：S23.1 匿名 DML fail-closed 后 protocol_audit_log 5 测试红（exec_as_admin 模式对齐 db_stress.rs）
- 候选 ad17cc8a（2026-08-22，重叠 58%）：test(audit): protocol_audit_log 修绿（S23.1 匿名 DML 拒绝后 fixture 缺失——exec_as_admin 同 
- 候选 f452f6db（2026-07-15，重叠 46%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 8f5c4fa4（2026-09-20，重叠 37%）：feat(batch-2): FLOAT_XOR 车道全链路(§4.3.1 Chimp 简化)——写侧 try_float_xor_raw(位模式 XOR 前导

## 4a7d9fda
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：**全页导航走查（33 路由，用户反馈驱动追加，2026-08-22 第二轮）**：附录 B 之外全部页面逐页 goto + 错误文案扫描——29 路由零错误；4 页抓出真问题（4a7d9fda 修复）：external-sources / data-integration / migration-tasks / mi
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 21814227（2026-08-22，重叠 16%）：refactor(admin): handle_audit_list 收编 admin::audit——移出 datafusion-integration fe

## 41df967a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：**全页导航走查（33 路由，用户反馈驱动追加，2026-08-22 第二轮）**：附录 B 之外全部页面逐页 goto + 错误文案扫描——29 路由零错误；4 页抓出真问题（4a7d9fda 修复）：external-sources / data-integration / migration-tasks / mi
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 21814227（2026-08-22，重叠 16%）：refactor(admin): handle_audit_list 收编 admin::audit——移出 datafusion-integration fe

## 6c651570
- 文件：plans/plan26-dashboard-config-completion.md;plans/plan31-dashboard-datamgmt.md
- 摘录：**DSQP 协议切换（用户反馈"好多 Invalid Request /dsqp"，2026-08-22 第三轮，6c651570）**：rmcp 收割（0af8ec5c）后 `/dsqp` 只收原生 DSQP JSON（顶层 operation），前端 dsqp.ts 仍发 JSON-RPC tools/call 
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 6320153f（2026-08-22，重叠 21%）：docs(plan26): DSQP 协议切换记录（cb2ae10e）——rmcp 收割后前端 dsqp.ts 原生协议迁移
- 候选 cb2ae10e（2026-08-22，重叠 20%）：fix(dashboard): dsqp.ts 切换原生 DSQP 协议——JSON-RPC 信封被 /dsqp -32600 拒绝

## 0af8ec5c
- 文件：plans/plan26-dashboard-config-completion.md;plans/rmcp-spike-checklist.md
- 摘录：**DSQP 协议切换（用户反馈"好多 Invalid Request /dsqp"，2026-08-22 第三轮，6c651570）**：rmcp 收割（0af8ec5c）后 `/dsqp` 只收原生 DSQP JSON（顶层 operation），前端 dsqp.ts 仍发 JSON-RPC tools/call 
- 候选 761927b3（2026-08-22，重叠 21%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 6320153f（2026-08-22，重叠 21%）：docs(plan26): DSQP 协议切换记录（cb2ae10e）——rmcp 收割后前端 dsqp.ts 原生协议迁移
- 候选 cb2ae10e（2026-08-22，重叠 20%）：fix(dashboard): dsqp.ts 切换原生 DSQP 协议——JSON-RPC 信封被 /dsqp -32600 拒绝

## b3f6ad21
- 文件：plans/plan27-columnar-arrow-zerocopy.md
- 摘录：- 前提已就绪：第 4/5 个静默正确性 bug（b3f6ad21 / f884d0a1）修复后，
- 候选 67c23719（2026-08-21，重叠 24%）：fix(storage): PaxBackend Decimal 列静默清零——TPC-H 统一口径重跑挖出第 4 个静默正确性 bug

## f884d0a1
- 文件：plans/plan27-columnar-arrow-zerocopy.md
- 摘录：- 前提已就绪：第 4/5 个静默正确性 bug（b3f6ad21 / f884d0a1）修复后，
- 候选 67c23719（2026-08-21，重叠 24%）：fix(storage): PaxBackend Decimal 列静默清零——TPC-H 统一口径重跑挖出第 4 个静默正确性 bug

## 938fc092
- 文件：plans/plan29-streaming-execution.md;plans/rmcp-spike-checklist.md
- 摘录：- gap_analysis §4 两项 P0：①PAX→Arrow 麻拷贝已由 **plan27**（938fc092）完成；
- 候选 f452f6db（2026-07-15，重叠 26%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 a37a93e2（2026-08-21，重叠 26%）：feat(datafusion): plan27 实施——columnar→Arrow 零拷贝转换（W1-W4 全落地）
- 候选 cebc07c2（2026-08-21，重叠 23%）：docs(plan): plan27 立项——columnar→Arrow 零拷贝转换（消灭适配层最大单项税）

## 22d79298
- 文件：plans/plan30-columnar-zone-map-pruning.md
- 摘录：## 2. 现状核验（2026-08-22 HEAD 22d79298 锚点；行号会漂移，以符号为准）
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## 40ba3856
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan34-workspace-crate-split.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## 38467fb3
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## 3419f667
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## bc6f1d9e
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 第 6 笔（bc6f1d9e，集成测试 + 敏感表拦截）**：
- 候选 9f580db6（2026-08-23，重叠 38%）：docs(plan31): 轮 2.1 第 6 笔交付记录——敏感表拦截缺口复盘 + protocol 回归改期说明
- 候选 37a087ad（2026-08-23，重叠 29%）：test(plan31-2.1): 用户管理集成测试 7 场景全绿 + 凭证敏感表外部访问拦截
- 候选 6969b8b1（2026-09-20，重叠 17%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## c4259238
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：完整版：基建 + 全站迁移两笔提交 c4259238/4332b230，见下交付记录）
- 候选 67e2049e（2026-08-23，重叠 37%）：docs(plan31): 轮 3.3 ✅ 完整版交付记录（基建 + 全站迁移两笔）
- 候选 67386805（2026-08-23，重叠 17%）：refactor(dashboard): persister 全站迁移——22 页 on-mount load 改 useQuery（plan31 3.3 完整

## 4332b230
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：完整版：基建 + 全站迁移两笔提交 c4259238/4332b230，见下交付记录）
- 候选 67e2049e（2026-08-23，重叠 37%）：docs(plan31): 轮 3.3 ✅ 完整版交付记录（基建 + 全站迁移两笔）
- 候选 67386805（2026-08-23，重叠 17%）：refactor(dashboard): persister 全站迁移——22 页 on-mount load 改 useQuery（plan31 3.3 完整

## d9fd2839
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan33-rotation-clustering.md
- 摘录：`cargo check --lib` 零错误；随后两笔提交落账（d9fd2839 relations 透传 /
- 候选 988deced（2026-08-23，重叠 43%）：docs(plan31): 债务清单进度——cargo check 绿 + relations/告警插件两笔落账；单测/实测受阻口径
- 候选 f452f6db（2026-07-15，重叠 39%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 36%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## facd924a
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan32-pax-zerocopy-arrow-sharing.md
- 摘录：facd924a AlertWebhookHook）。**未完**：6 个新单测（metrics 3 + alert 3）+
- 候选 a86a5c90（2026-08-23，重叠 34%）：feat(hooks): AlertWebhookHook 访问失败告警插件——on_access 挂载点 + 环境变量驱动安装
- 候选 6969b8b1（2026-09-20，重叠 32%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 f452f6db（2026-07-15，重叠 29%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## b3776b9a
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：- **P1 ECharts 仪表盘** ✅ 第一波 2026-08-23（b3776b9a，等编译窗口浏览器实测）：
- 候选 a203af60（2026-08-23，重叠 24%）：docs(plan31): ECharts 第一波交付记录 + loopback 故障归档（实测并入一起验批次）
- 候选 5aeb77d9（2026-08-23，重叠 19%）：feat(dashboard): ECharts 第一波——概览页 QPS/延迟时序+存储分层饼图、慢查询页散点+热力图
- 候选 a1186460（2026-08-24，重叠 17%）：docs(plan31): ECharts 第三波交付记录（存储分层页两图）

## c1de06e7
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**第二波** ✅ 2026-08-23（c1de06e7）：审计页操作分布环形图 + 事件时间线
- 候选 170ac2ff（2026-08-23，重叠 34%）：feat(dashboard): ECharts 第二波——审计页操作分布+事件时间线、集群页节点请求量图
- 候选 9a1b242a（2026-08-26，重叠 20%）：fix(plan34): 20260825 审计修复批——feature 转发×4 断链补齐 + CI failpoints/mcp-sdk + embeddi
- 候选 60ab13f9（2026-08-26，重叠 17%）：fix(bench): B#4 recluster 轮补 TPCH_DATASET=off——修 2026-08-25 首跑重排静默跳过

## 66eaba30
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan34-workspace-crate-split.md
- 摘录：仅 +3KB（按需引入只补 BarChart）。**第三波** ✅ 2026-08-24（66eaba30）：
- 候选 c17517fd（2026-08-24，重叠 22%）：feat(dashboard): ECharts 第三波——存储分层页趋势采样图 + per-table 堆叠分布图
- 候选 9a1b242a（2026-08-26，重叠 19%）：fix(plan34): 20260825 审计修复批——feature 转发×4 断链补齐 + CI failpoints/mcp-sdk + embeddi
- 候选 caff3abc（2026-08-27，重叠 16%）：docs: BNF operation set sync + 20260825-todo 落账

## cf2a0178
- 文件：plans/plan33-rotation-clustering.md
- 摘录：（同事 plan34 S1-3 提交 cf2a0178 的坑）：`PksError::Reqwest/Calamine`
- 候选 eb38dd43（2026-09-19，重叠 28%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 f452f6db（2026-07-15，重叠 26%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 e7f67b20（2026-08-24，重叠 26%）：refactor(plan34): S3-c 批4——pks-storage 中层七目录迁入（wal/saga/pipeline_core 等 ~5.8K）

## 6ad52895
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6ad52895` | entity 域迁入 pks-common（15 文件 git mv + 原位 re-export）+ postcard skip_serializing_if 修复（FieldDef::max_length，非自描述格式陷阱） | #7 |
- 候选 f452f6db（2026-07-15，重叠 43%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 b03a53c9（2026-09-19，重叠 40%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 6969b8b1（2026-09-20，重叠 39%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## 6cb148fd
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6cb148fd` | WalEntry/WalOpType/LSN newtype 族下沉 pks-common::wal | — |
- 候选 58706e1c（2026-08-23，重叠 74%）：feat(plan34-S1): WalEntry/WalOpType/LSN newtype 族下沉 pks-common（hooks 前置②）
- 候选 3ea06223（2026-09-20，重叠 39%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,
- 候选 0775250e（2026-09-20，重叠 39%）：feat(batch-3a): 向量内存类型链第一层——CompactValue::Vector(Box<[f32]>)/FieldType::Vector{d

## fcc641a8
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `fcc641a8` | Principal + CURRENT_PRINCIPAL task-local 下沉 + **pks-hooks crate 诞生**（PksHook trait + HookRegistry，仅依赖 common） | — |
- 候选 bb18c7b7（2026-08-23，重叠 35%）：feat(plan34-S1): Principal/task-local 下沉 + pks-hooks crate 抽取（S1 主干三件套收口）
- 候选 b03a53c9（2026-09-19，重叠 33%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 632fb2a2（2026-09-20，重叠 33%）：feat+fix(batch-4c-2): 类型-编码矩阵 roundtrip(附录 E 验收)+两真违约修复——8 测:整数族(窄域 forbp/宽域 fix

## c169d63c
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| 同事 `c169d63c` | 工作区全量入库（收走 value/decimal 下沉批，注明 plan34 配套） | — |
- 候选 6e926438（2026-08-22，重叠 34%）：feat(batch): 工作区全量入库——plan26 配置管控 + decimal i128 收尾 + i18n 双语 + bughunt 测试迁移
- 候选 03029b8d（2026-09-20，重叠 30%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(
- 候选 b7426f88（2026-09-20，重叠 27%）：feat(batch-3c): VECTOR 帧(enc 12,§4.3.3)写侧+读臂全链路——f32 平铺首版。写侧 try_vector_raw(dim 

## 0760ae4f
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `0760ae4f` | **pks-plugin-core crate 诞生**（Plugin/PluginRegistry/能力 trait 契约层）+ Any 通道 trait 反转；storage_config.rs（BitcaskConfig/CamalParamsCache）下沉 | #4（#12 方向
- 候选 6969b8b1（2026-09-20，重叠 37%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 0775250e（2026-09-20，重叠 37%）：feat(batch-3a): 向量内存类型链第一层——CompactValue::Vector(Box<[f32]>)/FieldType::Vector{d
- 候选 f452f6db（2026-07-15，重叠 35%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## 8f9711a0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `8f9711a0` | 批 B：io_util 下沉（fsync 范式 5 函数，原位薄 re-export）+ Embed 三类型下沉（TableEmbedConfig/EmbedCacheConfig/EmbedFallbackConfig）；EmbedGlobalConfig 因八字段引用留守 EmbedS
- 候选 f452f6db（2026-07-15，重叠 25%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 3ea06223（2026-09-20，重叠 25%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,
- 候选 03029b8d（2026-09-20，重叠 25%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(

## d9fdcb72
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `d9fdcb72` | tests/ 四目标编译修复（with_defaults→registry_defaults ×11 + Dsqp/SmCrypto 默认 PluginExt）；运行失败 6 项全部归因 pre-existing | — |
- 候选 09e53a59（2026-08-23，重叠 49%）：fix(plan34): tests/ 四目标编译修复——with_defaults→registry_defaults + 非存储插件默认 PluginExt
- 候选 f452f6db（2026-07-15，重叠 37%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 28%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## 6c1437be
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6c1437be` | **pks-obs crate 诞生**（metrics/net_guard×2/monitoring×7/k8s，仅依赖 common+tracing/chrono）——S1 四契约 crate 收口；随迁复活 metrics_tests 死文件并修 uptime 整秒截断断言 | — 
- 候选 f452f6db（2026-07-15，重叠 38%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 d5ff0c68（2026-09-20，重叠 34%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 28b86c1b（2026-09-19，重叠 33%）：feat(format,plan46): v1.12/v1.13 §7.9 代码级从零解析器演练验收通过——格式冻结。crates/pks-format 参考读

## 36763be8
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `36763be8` | **pks-gpu crate 诞生**：src/storage/gpu 22 文件整域 git mv（Vulkan 管线/GpuExecutor 路由/动态阈值/RL 调优）+ naga build.rs 与 9 个 .comp shader 随迁；SM 面（batch_sm2/sm3/
- 候选 b03a53c9（2026-09-19，重叠 30%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 6969b8b1（2026-09-20，重叠 30%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 da3b5ef2（2026-09-20，重叠 29%）：feat(batch-4c-1): idx v3 bloom 读侧消费链闭合——侦察发现写侧实生成已就位(pax_stream build_bloom_bitm

## 7120f273
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `7120f273` | **pks-crypto crate 诞生**：src/crypto 113 文件 22.9K 行整域 git mv + sm_api_gpu 随迁（#2 终态：pks-crypto → pks-gpu 单向）；5 跨域测试留根（S3 随 crypto_guard 归位）；6 featur
- 候选 b3115db3（2026-08-23，重叠 34%）：docs(plan34): S2-2 pks-crypto 落账——#2 终态（sm_api_gpu 随迁归位）+ feature 泄漏接线 + 死文件复活断言
- 候选 eb38dd43（2026-09-19，重叠 26%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 6969b8b1（2026-09-20，重叠 25%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v

## aeb5dc51
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `aeb5dc51` | **pks-fulltext crate 诞生**：bm25（index/rrf/predictor）+ tokenizer 14 文件纯算法域 git mv；hybrid/tests/bench 留根（HybridSearcher 硬依赖 vector 域，S3 随 pks-vector
- 候选 6969b8b1（2026-09-20，重叠 42%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 b03a53c9（2026-09-19，重叠 38%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 eb38dd43（2026-09-19，重叠 36%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 69bdffff
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 处，全部实现早于断言、断言未同步，本批零改动两文件）：round27_tokenizer ×2（035344d6 07-04 下划线定分隔符 vs 69bdffff 08-13 断言保留）、plan0_bm25 df=0（A46 query expansion 扩展词命中已索引词
- 候选 f452f6db（2026-07-15，重叠 25%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 22%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 21%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## e326611c
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 处，全部实现早于断言、断言未同步，本批零改动两文件）：round27_tokenizer ×2（035344d6 07-04 下划线定分隔符 vs 69bdffff 08-13 断言保留）、plan0_bm25 df=0（A46 query expansion 扩展词命中已索引词
- 候选 f452f6db（2026-07-15，重叠 25%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 22%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 21%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## b561cd42
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- `diskann_build_multiple_search_topk` 失败（diskann_index_tests.rs:187，确定性复现 3/3）：断言 PQ 近似搜索 top-1 精确性（期望距离 0 的自身向量），但 `DiskAnnIndex::search` 是 PQ 近似（无精确重排，rerank
- 候选 f452f6db（2026-07-15，重叠 39%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 36%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 34%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## f84f8085
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 笔）：① edge_props 死字段（f84f8085 07-31 诞生即死，git grep 零消费者，crate 化后 dead_code warning 显形，同 S2-1 encode_i64_ordered）② embedding 9 测试断言漂移（c169d63c 
- 候选 f452f6db（2026-07-15，重叠 35%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 32%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 eb38dd43（2026-09-19，重叠 27%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## dd01c674
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：S3-a 段收口裁定（2026-08-24，a3~a7 五批窗口期定稿；a3~a5 已于同日验收销账 + commit `dd01c674`/`b1285d1e` 落库）：
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## b1285d1e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：S3-a 段收口裁定（2026-08-24，a3~a7 五批窗口期定稿；a3~a5 已于同日验收销账 + commit `dd01c674`/`b1285d1e` 落库）：
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## 5a513404
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **验收销账（2026-08-24 晨，bench 05:50 结束后窗口）**：check 抓出静态盲区 3 处（ColumnarChunk 词序陷阱、utils:: 相对路径、SmallStr/HashMap/Value import）+ 连坐面 2 笔（ChunkColumn/ColumnarChunk ~3
- 候选 761927b3（2026-08-22，重叠 18%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at

## 614c28b0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误
- 候选 761927b3（2026-08-22，重叠 37%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 94d33bc1（2026-08-26，重叠 16%）：docs(reports): S1 pre-existing 失败台账——全清零终局（saga×4+bitcask+engine 6 真 bug / execu
- 候选 f06ecfb3（2026-08-27，重叠 15%）：fix(tests): ownership_rls_attacks 两测试对齐 plan37 v1.6 确认流——DELETE 全表两段式确认

## d21e53fa
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误
- 候选 761927b3（2026-08-22，重叠 37%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 94d33bc1（2026-08-26，重叠 16%）：docs(reports): S1 pre-existing 失败台账——全清零终局（saga×4+bitcask+engine 6 真 bug / execu
- 候选 f06ecfb3（2026-08-27，重叠 15%）：fix(tests): ownership_rls_attacks 两测试对齐 plan37 v1.6 确认流——DELETE 全表两段式确认

## a5d41460
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误
- 候选 761927b3（2026-08-22，重叠 37%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 94d33bc1（2026-08-26，重叠 16%）：docs(reports): S1 pre-existing 失败台账——全清零终局（saga×4+bitcask+engine 6 真 bug / execu
- 候选 f06ecfb3（2026-08-27，重叠 15%）：fix(tests): ownership_rls_attacks 两测试对齐 plan37 v1.6 确认流——DELETE 全表两段式确认

## 2ad30873
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞
- 候选 80ad331a（2026-08-24，重叠 32%）：docs(plan34): #4 补刀落账——TypedColumn 解锁 IndexPlugin 入 plugin-core，类型阻塞环闭合
- 候选 9bc544dd（2026-08-24，重叠 26%）：refactor(plan34): #4 补刀第二批——IndexPlugin trait 入 pks-plugin-core，storage→plugin 生
- 候选 78f57578（2026-08-24，重叠 22%）：refactor(plan34): S4-批A 前置小手术——AuditConfig 下沉 pks-common + StorageEnginePlugin/P

## 31d29ff3
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞
- 候选 80ad331a（2026-08-24，重叠 32%）：docs(plan34): #4 补刀落账——TypedColumn 解锁 IndexPlugin 入 plugin-core，类型阻塞环闭合
- 候选 9bc544dd（2026-08-24，重叠 26%）：refactor(plan34): #4 补刀第二批——IndexPlugin trait 入 pks-plugin-core，storage→plugin 生
- 候选 78f57578（2026-08-24，重叠 22%）：refactor(plan34): S4-批A 前置小手术——AuditConfig 下沉 pks-common + StorageEnginePlugin/P

## 96bf3a5d
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞
- 候选 80ad331a（2026-08-24，重叠 32%）：docs(plan34): #4 补刀落账——TypedColumn 解锁 IndexPlugin 入 plugin-core，类型阻塞环闭合
- 候选 9bc544dd（2026-08-24，重叠 26%）：refactor(plan34): #4 补刀第二批——IndexPlugin trait 入 pks-plugin-core，storage→plugin 生
- 候选 78f57578（2026-08-24，重叠 22%）：refactor(plan34): S4-批A 前置小手术——AuditConfig 下沉 pks-common + StorageEnginePlugin/P

## a4157778
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _
- 候选 761927b3（2026-08-22，重叠 26%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 0f819812（2026-08-24，重叠 18%）：refactor(plan34): #12 破环批次B——audit 域挪 executor，protocol→storage 生产依赖归零
- 候选 e4656009（2026-08-25，重叠 16%）：feat(plan34): S6 测试归位全批闭合——protocol 35 + cli/crypto/auth 15 + storage 412 迁 test

## 3e9abb58
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _
- 候选 761927b3（2026-08-22，重叠 26%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 0f819812（2026-08-24，重叠 18%）：refactor(plan34): #12 破环批次B——audit 域挪 executor，protocol→storage 生产依赖归零
- 候选 e4656009（2026-08-25，重叠 16%）：feat(plan34): S6 测试归位全批闭合——protocol 35 + cli/crypto/auth 15 + storage 412 迁 test

## a08dfac0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _
- 候选 761927b3（2026-08-22，重叠 26%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 0f819812（2026-08-24，重叠 18%）：refactor(plan34): #12 破环批次B——audit 域挪 executor，protocol→storage 生产依赖归零
- 候选 e4656009（2026-08-25，重叠 16%）：feat(plan34): S6 测试归位全批闭合——protocol 35 + cli/crypto/auth 15 + storage 412 迁 test

## c18433b9
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _
- 候选 761927b3（2026-08-22，重叠 26%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 0f819812（2026-08-24，重叠 18%）：refactor(plan34): #12 破环批次B——audit 域挪 executor，protocol→storage 生产依赖归零
- 候选 e4656009（2026-08-25，重叠 16%）：feat(plan34): S6 测试归位全批闭合——protocol 35 + cli/crypto/auth 15 + storage 412 迁 test

## 0c7337442960c0ce
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _
- 候选 761927b3（2026-08-22，重叠 26%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 0f819812（2026-08-24，重叠 18%）：refactor(plan34): #12 破环批次B——audit 域挪 executor，protocol→storage 生产依赖归零
- 候选 e4656009（2026-08-25，重叠 16%）：feat(plan34): S6 测试归位全批闭合——protocol 35 + cli/crypto/auth 15 + storage 412 迁 test

## e788ff5f
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2
- 候选 761927b3（2026-08-22，重叠 24%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 93d15e7e（2026-08-25，重叠 17%）：refactor(plan34): S5-批C pks-datafusion 立 crate + pks-pgwire 回挂——datafusion 域 17 
- 候选 77f17031（2026-08-24，重叠 17%）：refactor(plan34): #9 破环——/api/sql handler 归位 mcp 域，sql_compat→datafusion 反向归零

## fd2b93ab
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2
- 候选 761927b3（2026-08-22，重叠 24%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 93d15e7e（2026-08-25，重叠 17%）：refactor(plan34): S5-批C pks-datafusion 立 crate + pks-pgwire 回挂——datafusion 域 17 
- 候选 77f17031（2026-08-24，重叠 17%）：refactor(plan34): #9 破环——/api/sql handler 归位 mcp 域，sql_compat→datafusion 反向归零

## 11ec62c2
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2
- 候选 761927b3（2026-08-22，重叠 24%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 93d15e7e（2026-08-25，重叠 17%）：refactor(plan34): S5-批C pks-datafusion 立 crate + pks-pgwire 回挂——datafusion 域 17 
- 候选 77f17031（2026-08-24，重叠 17%）：refactor(plan34): #9 破环——/api/sql handler 归位 mcp 域，sql_compat→datafusion 反向归零

## 581b7eee
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2
- 候选 761927b3（2026-08-22，重叠 24%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 93d15e7e（2026-08-25，重叠 17%）：refactor(plan34): S5-批C pks-datafusion 立 crate + pks-pgwire 回挂——datafusion 域 17 
- 候选 77f17031（2026-08-24，重叠 17%）：refactor(plan34): #9 破环——/api/sql handler 归位 mcp 域，sql_compat→datafusion 反向归零

## 23f9d2dc
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#6**（`23f9d2dc`）：记账 5+4 处实查双向各 2~4——ObjectStoreConfig 下沉 pks_common::storage_config（与 BitcaskConfig 同居）；BitcaskParams 别名改直引（S1 下沉的漏网尾巴，pks_common 里别名早已备好）；E
- 候选 94db87fa（2026-08-24，重叠 34%）：refactor(plan34): #6 破环——storage↔config 双向归零，ObjectStoreConfig 下沉 pks_common
- 候选 da3b5ef2（2026-09-20，重叠 27%）：feat(batch-4c-1): idx v3 bloom 读侧消费链闭合——侦察发现写侧实生成已就位(pax_stream build_bloom_bitm
- 候选 3ea06223（2026-09-20，重叠 27%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,

## 24426a43
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#5**（`24426a43`）：预案"TxnSessionRegistry 挪 engine 侧"实查不可行——它深依赖 PksSessionContext（datafusion 域），挪走只是换符号续环。改 **Any 槽位擦除**：PksDb 持 `OnceLock<Arc<dyn Any + Send 
- 候选 f452f6db（2026-07-15，重叠 27%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 e7721afb（2026-09-19，重叠 24%）：test(pks-*): plan41.1 R15~R17 覆盖收敛叠加收编——auth/bitcask/common/datafusion/distribut
- 候选 b03a53c9（2026-09-19，重叠 24%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## 44a5de4e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#9**（`44a5de4e`）：预案"router trait 反转"实查无必要——反向 5 处全部集中在 handler.rs 一个文件，它本质是 /api/sql HTTP 入口胶水（唯一生产消费者 mcp/http_sql.rs），git mv 挪 `src/mcp/sql_http_handler.r
- 候选 6969b8b1（2026-09-20，重叠 28%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 f452f6db（2026-07-15，重叠 24%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 8bedfda1（2026-09-05，重叠 24%）：docs(quality): 陈旧文件名指针批量修正——plan34/46 拆分后注释仍指向已不存在的单文件(adapters.rs→adapters/、sm4

## 83fbae5a
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**S3-c 画像 + 批1 binary_codec 下沉（2026-08-24，画像 83fbae5a / 批1 本 commit）**：画像三大裁定——①storage 生产面对未 crate 化域零真实依赖（12 处可疑全定性：6 死文件+4 破环有意 shim+1 root 转发+1 文档注释）；②真身 = 
- 候选 761927b3（2026-08-22，重叠 20%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at
- 候选 ab483545（2026-08-24，重叠 18%）：refactor(plan34): S3-c 批1——binary_codec 整目录下沉 pks-common（L0 codec 归宿）
- 候选 b261befa（2026-08-23，重叠 17%）：refactor(plan34): 破环#2+#12 批 C——pks_codec 下沉 pks-common，entity→storage 边清零

## 0458df7e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**S3-c 批2 pks-bitcask 落地（2026-08-24，两笔 0458df7e + 本 commit，workspace 第 16 员）**：画像三大随行裁定先行——①learned_index_pla 已是 shim（region/types/sorted_index.rs 改引 pks_learne
- 候选 907911ff（2026-08-24，重叠 25%）：refactor(plan34): S3-c 批2B——pks-bitcask 立 crate（L0 行缓冲引擎，workspace 第 16 员）
- 候选 78f57578（2026-08-24，重叠 23%）：refactor(plan34): S4-批A 前置小手术——AuditConfig 下沉 pks-common + StorageEnginePlugin/P
- 候选 761927b3（2026-08-22，重叠 22%）：fix(engine+protocol): 审计落表三处静默断链修复——① builder 路径 audit_manager 永久降级（new() 后从不 at

## 966a24c3
- 文件：plans/plan35-dsqp-protocol-spec.md;plans/plan37-dsqp-v16-intent-gate.md
- 摘录：（plan37 v1.6 定稿 966a24c3 已入库 2512 行——独立成文实质达成；不再另立
- 候选 f1b04f2c（2026-08-27，重叠 20%）：feat(plan37): v1.6 收尾六项——token 审计入链/verify 审批器/整链预检/rows_affected 统一/x- 扩展点/HTTP
- 候选 f06ecfb3（2026-08-27，重叠 20%）：fix(tests): ownership_rls_attacks 两测试对齐 plan37 v1.6 确认流——DELETE 全表两段式确认
- 候选 4754ccfe（2026-08-27，重叠 20%）：feat(plan37): v1.6 收尾验证三件——token 审计落表/整链预检/verify 档接线

## bea7c928021a
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：> 计划原文：`.zcode/plans/plan-sess_970ff85e-ad1c-4b07-b3e6-bea7c928021a.md`（三轮审计后定稿）。
- 候选 d5ff0c68（2026-09-20，重叠 25%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 28b86c1b（2026-09-19，重叠 25%）：feat(format,plan46): v1.12/v1.13 §7.9 代码级从零解析器演练验收通过——格式冻结。crates/pks-format 参考读
- 候选 f452f6db（2026-07-15，重叠 22%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## bb9d944f
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S0 | 看门狗 `\Memory\Available Bytes` 口径（FreePhysicalMemory 不含 standby list，mmap 重负载误杀健康轮） | bb9d944f |
- 候选 f452f6db（2026-07-15，重叠 36%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 33%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b7426f88（2026-09-20，重叠 32%）：feat(batch-3c): VECTOR 帧(enc 12,§4.3.3)写侧+读臂全链路——f32 平铺首版。写侧 try_vector_raw(dim 

## 3add4ac5
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S2 | 惰性块扫描 opt-in 全链路：`PaxBackend::open_path_lazy`（mmap + idx 按需解压单块即弃）+ `scan_columns_iter` + 流式 `PksScanExec`；eager-vs-lazy 差分测试为验收门 | 3add4ac5 |
- 候选 66ee2739（2026-08-25，重叠 52%）：feat(plan36): S2 惰性块扫描 opt-in 全链路——open_path_lazy + scan_columns_iter + 流式 PksSc
- 候选 6969b8b1（2026-09-20，重叠 38%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 f452f6db（2026-07-15，重叠 37%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## 6dc9aae5
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S1a/S3 接线 | `PksDbBuilder::with_pax_lazy_open` + `PksDb::open_path_lazy`（含 recover_from_disk）+ `PksSessionContext::new_with_runtime`（FairSpillPool + DiskManag
- 候选 f452f6db（2026-07-15，重叠 48%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 6969b8b1（2026-09-20，重叠 45%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 5561f926（2026-08-25，重叠 42%）：feat(plan36): S1a/S3 接线——builder with_pax_lazy_open + engine open_path_lazy + DF

## ab2571d8
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S1a+S3+S4 bench 面 | `tpch_dataset.rs` 8 表流式物化 + 指纹复用；bench dataset/lazy/溢写环境默认开；diff 八表流式化 + 同源地板；**首物化 rename 句柄死锁终修（直写 final_dir）** | ab2571d8 |
- 候选 d4523bd2（2026-08-25，重叠 46%）：feat(plan36): S1a+S3+S4 bench 面——数据集物化复用 + lazy/溢写开库 + diff 有界化；rename 句柄死锁终修（直写
- 候选 f452f6db（2026-07-15，重叠 27%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 b03a53c9（2026-09-19，重叠 26%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## 7561e43b
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录："根治"，zstd 档问题仍在（Q21 专项见 7561e43b 探针）。单点：Q1
- 候选 63fc3327（2026-09-15，重叠 16%）：test(distributed): 快照/恢复面杀手组——grad3 score 46.2%→75.6% 追平 grad2（plan41 §11.28）

## 1ab73d49
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> **前置**：plan34 拆分已闭合（feature 转发修复 1ab73d49）；registry 已申报 v1.6 版本号（未申报意图闸门能力）
- 候选 eb38dd43（2026-09-19，重叠 25%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b03a53c9（2026-09-19，重叠 25%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx
- 候选 9a1b242a（2026-08-26，重叠 25%）：fix(plan34): 20260825 审计修复批——feature 转发×4 断链补齐 + CI failpoints/mcp-sdk + embeddi

## 825745f8
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ① `825745f8` 三缺陷修复——策略写入即丢（set 走 bitcask ensure_namespace 只建热区，独立 store 回源 scan 静默 None；同 store 缓存命中造成测试假绿）/ IntentDefenseHook 死代码（零构造点）→ 接线 build_hook_regist
- 候选 eb38dd43（2026-09-19，重叠 29%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 6969b8b1（2026-09-20，重叠 29%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 da3b5ef2（2026-09-20，重叠 28%）：feat(batch-4c-1): idx v3 bloom 读侧消费链闭合——侦察发现写侧实生成已就位(pax_stream build_bloom_bitm

## 9d07ba74
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ② `9d07ba74` v1.6 收尾六项——token 生命周期审计入链（原 audit:None 全落 debug 日志）/ L3 verify 档 StaticTicketVerifier（五维校验）/ internal call 整链预检 + meta 透传（saga/serial/parallel 三处
- 候选 f452f6db（2026-07-15，重叠 34%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 32%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 3ea06223（2026-09-20，重叠 29%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,

## ec95d9a5
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ③ `ec95d9a5` 收尾验证三件 + 两个真 bug——**确认重放链路断链**（delete.rs:61 二次空 filters 检查无持戳豁免，token 消费成功后永远 error；S1 组件单测从未走通 e2e 链路）/ **整链预检判据错误**（用放行戳判据但外层 Saga 永不持戳，带 why 也
- 候选 6969b8b1（2026-09-20，重叠 17%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 f452f6db（2026-07-15，重叠 16%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 8f5c4fa4（2026-09-20，重叠 16%）：feat(batch-2): FLOAT_XOR 车道全链路(§4.3.1 Chimp 简化)——写侧 try_float_xor_raw(位模式 XOR 前导

## 22bd43f4
- 文件：plans/plan38-pax-v5-typed-encoding.md;plans/plan46-pax-final-format.md
- 摘录：- **已入库**（22bd43f4 读路径簇）：v5 FORBP 写/读全链（`try_build_v4_frame`
- 候选 6969b8b1（2026-09-20，重叠 44%）：refactor(storage,batch-1): v4 读臂删除(§4.6 迁移完成即删)+增量检查点 delta 切 v5。删:load_blocks(v
- 候选 d5ff0c68（2026-09-20，重叠 42%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 8f5c4fa4（2026-09-20，重叠 33%）：feat(batch-2): FLOAT_XOR 车道全链路(§4.3.1 Chimp 简化)——写侧 try_float_xor_raw(位模式 XOR 前导

## 200b43a7
- 文件：plans/plan38-policy-observability-delegation.md
- 摘录：> 前置：plan24 P0a/P0b/P1-A/P1-B 已全部落地（P0b = `c9923435`，P1-B = `200b43a7`）。
- 候选 98707a35（2026-08-27，重叠 20%）：feat(plan24): P0b JWT/OAuth Token 面——插件式 JwtAuthHook + __pks_identity_map + RS25
- 候选 87506195（2026-08-27，重叠 20%）：feat(plan24): P1-B 向量检索行级 owner 过滤——ANN pre-filter 接入归属章
- 候选 fbb0dd79（2026-08-23，重叠 18%）：feat(plan34-S1): pks-obs crate 抽取——S1 四契约 crate 全部落地

## 827ea3e1
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：#### S12 扫描 metrics 补挂 + S11 减法账修正（2026-08-30，827ea3e1）
- 候选 cd2befca（2026-08-30，重叠 32%）：feat(plan39 S12): PksScanExec 补挂扫描 metrics——解码可观测性落地
- 候选 289f83fa（2026-08-30，重叠 19%）：docs(plan39): S12 直读翻案 S11 减法账——减法口径升格铁律候选
- 候选 0ef59f3d（2026-08-28，重叠 19%）：docs(todo): 20260825-todo 状态更新至 2026-08-28 晚--两大收口复盘 + 剩余工作量三桶

## 0a8f695a
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：§12.5 的 **Q17 -53%（87.8→41.7ms）不可复现**：同 exe（0a8f695a）复跑
- 候选 1055f5e6（2026-08-31，重叠 29%）：docs(plan39 §12.5b): S13 归因修正——Q17 -53% 不可复现（单点波动），稳态开/关持平；三次反转全留痕（探针时序/单点median
- 候选 f6d85ab6（2026-08-31，重叠 17%）：fix(stats): 列级 null_count 上报改 opt-in（PKS_NULL_STATS=1）——急切逐块数 null 被 DF FilterEx
- 候选 df84a713（2026-09-19，重叠 17%）：feat(format,plan46): 参考读侧随 batch-1 长大——varint 编码器/forbp base u128(DEC128×forbp 放

## f99919a3
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：三张 issue 草稿全部落盘（f99919a3）：
- 候选 c993ebb6（2026-08-31，重叠 52%）：docs(plan39 §12.6): 上游反哺工程收口——三张 issue 草稿全落盘（字典税★★★/membership契约★★/IS NOT NULL★★
- 候选 c3fc9c20（2026-09-16，重叠 29%）：fix(datafusion): 跨类型 IN 计划级短路——analyzer type_coercion 对 InSubquery 直接抛 cast erro
- 候选 b1875661（2026-08-31，重叠 24%）：docs(issue-3/3): IS NOT NULL 全量下推消除草稿——无统计 provider 的 join 键 100% selectivity 过滤

## b00a51f3
- 文件：plans/plan39-scan-consumption-chain.md;plans/plan43.md
- 摘录：- 配套：pks 侧 ChunkColumn::null_count()（b00a51f3）喂统计——PR 合并后我们
- 候选 8f6de182（2026-08-31，重叠 49%）：feat(stats): ChunkColumn::null_count()（全 11 变体）+ PksScanExec 列级 null_count Exact
- 候选 3ea06223（2026-09-20，重叠 44%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,
- 候选 03029b8d（2026-09-20，重叠 40%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(

## b466b6b5
- 文件：plans/plan39-scan-consumption-chain.md;plans/plan43.md;plans/plan44-duckdb-informed-perf.md
- 摘录：**修复**：PKS_NULL_STATS=1 opt-in（b466b6b5），默认关。
- 候选 f6d85ab6（2026-08-31，重叠 61%）：fix(stats): 列级 null_count 上报改 opt-in（PKS_NULL_STATS=1）——急切逐块数 null 被 DF FilterEx
- 候选 d809d1fc（2026-09-18，重叠 18%）：test(engine): rls.rs 深面补测 9 测——批量谓词拒行号定位/fail-open/op异构/归属闸门批孤儿/缓存并发编译恰一次/Storag
- 候选 572e1300（2026-09-20，重叠 18%）：fix+chore(batch-2 交叉验证收口): 全 workspace 编译断裂修复——fuzz 4 目标(pax_block_fuzz 切 v5 API

## 8c22038b
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：**验证终态**（门控版 exe 8c22038b，两轮独立复跑）：Q19 45.3/47.3 ✓ 回归
- 候选 63ea8746（2026-09-01，重叠 22%）：index on master: de764e9e docs(plan39 §12.8): 统计上报实效验证——隐藏规划税实锤+opt-in 收口，Q19/Q8
- 候选 de764e9e（2026-08-31，重叠 19%）：docs(plan39 §12.8): 统计上报实效验证——隐藏规划税实锤+opt-in 收口，Q19/Q8 回归基线，Q2 波动归机器态；门控版验证绿可合
- 候选 8096e554（2026-09-16，重叠 17%）：test(slt): is_query_sql 白名单对齐 DuckDB 有结果集语句——COPY 双向计数行/FROM 直查/DESCRIBE/括号开头复合查

## cd84a548
- 文件：plans/plan40-hook-mountpoint-roadmap.md
- 摘录：> + 示例插件（cd84a548）+ RLS 读侧迁出 + before_batch/before_wal 零消费者
- 候选 8f5c4fa4（2026-09-20，重叠 32%）：feat(batch-2): FLOAT_XOR 车道全链路(§4.3.1 Chimp 简化)——写侧 try_float_xor_raw(位模式 XOR 前导
- 候选 eb38dd43（2026-09-19，重叠 30%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 bae4b855（2026-09-20，重叠 30%）：feat(batch-2): FSST 车道全链路(§4.3.2 段级符号表)——plan46 简化语义:一 ref=一行完整值(符号 1..=254,len 

## fb07028
- 文件：plans/plan41-assets.md
- 摘录：- 首推：`fb07028`（834 文件 / 4503.8 万行）→ `c2fbfd4`（MANIFEST 指纹回填）；
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## c2fbfd4
- 文件：plans/plan41-assets.md
- 摘录：- 首推：`fb07028`（834 文件 / 4503.8 万行）→ `c2fbfd4`（MANIFEST 指纹回填）；
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

## 59ed419a8471c958
- 文件：plans/plan41-assets.md
- 摘录：- MANIFEST.toml：每源许可/上游 commit/拉取日期/内容指纹（首版 tree 聚合 `59ed419a8471c958`）；sqlite-slt 的 upstream_commit 标 unknown（迁入自纯文件拷贝无 .git），**下次同步 gregrahn 上游时补 pin**；
- 候选 d5ff0c68（2026-09-20，重叠 22%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 f452f6db（2026-07-15，重叠 20%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 b03a53c9（2026-09-19，重叠 19%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## ef1ffd49
- 文件：plans/plan41-assets.md
- 摘录：**搬运**（2026-09-07）：sparse checkout（`--depth 1 --filter=blob:none --sparse test/sql`，上游 master `ef1ffd49`）→ `pks-corpus/external/duckdb-slt/`，**4040 个 .test / 72
- 候选 8bedfda1（2026-09-05，重叠 27%）：docs(quality): 陈旧文件名指针批量修正——plan34/46 拆分后注释仍指向已不存在的单文件(adapters.rs→adapters/、sm4
- 候选 f036a4bf（2026-09-05，重叠 19%）：docs(quality): 陈旧指针修正补遗——5 个与同事 WIP 混装文件中以 hunk 级分离出的单行注释修正(replication/、plan26_
- 候选 862554e0（2026-09-05，重叠 19%）：chore(quality): TODO 普查清账——admin backup/restore 死桩删除(F46 已拦截,桩不可达) + sm9 过期 P0 注

## 16aad4e
- 文件：plans/plan41-sprints.md
- 摘录：- **构建实录**：WSL `/opt/sqlsmith` clone（第 3 次成功，前 2 次网络 EOF）+ cmake + make，依赖 cmake/libpq-dev/libpqxx-dev；二进制 `/opt/sqlsmith/build/sqlsmith`（16aad4e，2.4MB）。
- 候选 f452f6db（2026-07-15，重叠 24%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 23%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b03a53c9（2026-09-19，重叠 22%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## 1e3a8bf6
- 文件：plans/plan41-sprints.md
- 摘录：3. git 考古：8764b5ff（2026-09-04）提交了 pgwire_dml_tests **测试**，其 message 引用"配 1e3a8bf6 的 pks-pgwire-server"——**实现提交 1e3a8bf6 不存在于任何分支/stash/reflog 可达范围**（`git log 1e
- 候选 8bedfda1（2026-09-05，重叠 17%）：docs(quality): 陈旧文件名指针批量修正——plan34/46 拆分后注释仍指向已不存在的单文件(adapters.rs→adapters/、sm4
- 候选 2581beef（2026-09-04，重叠 16%）：build: 注册失联收口——pks-pgwire-server bin / diff_engine bench / tpch_diff 夜巡接线
- 候选 862554e0（2026-09-05，重叠 15%）：chore(quality): TODO 普查清账——admin backup/restore 死桩删除(F46 已拦截,桩不可达) + sm9 过期 P0 注

## aee9964fc1a12aa8
- 文件：plans/plan41-sprints.md
- 摘录：- **🔴 重大发现（推翻本轮全部历史数据）**：本机全局 `CARGO_TARGET_DIR=D:\pks-cache\pks-db\target` 被 cargo-mutants scratch 继承——mutant 编译产物写进主 target，cargo fingerprint 检测**源码变化但产物路径相同*
- 候选 9760dba9（2026-09-19，重叠 28%）：fix(ci): 三 job 首跑失败清偿——①workspace-tests.yml 补 CARGO_TARGET_DIR 防护(§11.54 同款 Wind
- 候选 3ea06223（2026-09-20，重叠 26%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,
- 候选 03029b8d（2026-09-20，重叠 25%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(

## 681edf34d206965e86b3e94f536e4246
- 文件：plans/plan41-sprints.md
- 摘录：- sm4/mod.rs 8 测试：**GB/T 32907-2016 附录 A 标准向量**（key=plaintext → 681edf34d206965e86b3e94f536e4246）、CBC 往返/篡改填充拒/链式扩散、雪崩效应、批量常量时间路径一致性。
- 候选 03029b8d（2026-09-20，重叠 18%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(
- 候选 3ea06223（2026-09-20，重叠 17%）：feat(batch-4a): 嵌套内存类型链——ColumnValue::List(Vec<ColumnValue>)/Struct(Vec<(String,
- 候选 f3bdb03f（2026-09-18，重叠 16%）：test(crypto): sm3/hash.rs 首覆盖 +6——GB/T 32905 标准向量(abc/空串)/批量与标量等价(17条含AVX2≥8触发+尾

## b78f59c7
- 文件：plans/plan41-sprints.md
- 摘录：- **vector/persist.rs（+6，.pksv 持久化首覆盖）**：save/load 往返（向量+JSON 元数据逐条）/加载后搜索仍精确（最近邻 id 锚）/坏 magic 拒载/截断文件拒载/空 store 往返（dim 保留）/缺文件 IO 错。🔴-1 sync_all 落盘审计锚随行锚定。〔20
- 候选 47baa2f3（2026-09-18，重叠 61%）：test(vector): vector/persist.rs 首覆盖 +6——.pksv 往返(向量+元数据 JSON)/加载后搜索仍精确/坏magic拒/截
- 候选 eb38dd43（2026-09-19，重叠 27%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 0775250e（2026-09-20，重叠 27%）：feat(batch-3a): 向量内存类型链第一层——CompactValue::Vector(Box<[f32]>)/FieldType::Vector{d

## 47c1fd78
- 文件：plans/plan41-sprints.md
- 摘录：- **主攻次序说明**：§11.86 三主攻（builder/engine_config/rls）中 builder.rs/engine_config.rs/lib.rs 正值同事 sha 验伪注释 WIP（`47c1fd78〔sha 验伪〕`标记，脏文件纪律不碰），本轮先攻唯一干净的 **rls.rs（733 行）
- 候选 d5ff0c68（2026-09-20，重叠 25%）：feat(batch-4b): LIST(enc 13)/STRUCT(enc 14) 嵌套帧写读全链路——Arrow offset 模型(§4.3.4/4.3
- 候选 4573676f（2026-09-18，重叠 25%）：docs(plan41): §11.86 挂账②①终稿——门控解门三连 83-88% 实证口径假象,executor 67.80 达标,engine 35.90
- 候选 f452f6db（2026-07-15，重叠 24%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt

## dba349b24
- 文件：plans/plan44-duckdb-informed-perf.md
- 摘录：- DataFusion 本地 clone：`/f/datachain/datafusion`（HEAD dba349b24 = 我们的 PR 分支）。
- 候选 fcd858dd（2026-08-21，重叠 35%）：fix(datafusion): 修复 sql-full feature 盲区编译错——copy_engine 残留 .await（acquire_write_
- 候选 f452f6db（2026-07-15，重叠 33%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 33%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:

## 9fc7a4d
- 文件：plans/plan44-duckdb-informed-perf.md
- 摘录：DF main（9fc7a4d）已吸收 hash 层字典修复（#24233 巨型 squash），Q2 型 +3% 已消；
- 候选 03029b8d（2026-09-20，重叠 16%）：feat(batch-3b): 向量内存类型链第二层——ColumnValue::Vector(Box<[f32]>)/TypedColumn::Vector(

## 9c660467
- 文件：plans/rmcp-spike-checklist.md
- 摘录：- `tests/audit_reports_24_27_regression.rs`：approx_cache get/put 签名在 9c660467 扩了 order_by/pagination/distinct 三参，测试没跟上（补 `&[]`/`None`/`false`）
- 候选 f452f6db（2026-07-15，重叠 49%）：--bug=clippy-fixes --user=lixc fix: resolve all clippy errors and warnings (empt
- 候选 eb38dd43（2026-09-19，重叠 45%）：feat(storage,batch-1): 写侧切 v5——plan46 §4.6 兼容政策(写入恒 version=5)。新增 pax_io_v5 编解码:
- 候选 b03a53c9（2026-09-19，重叠 41%）：feat(storage,batch-1): idx v3 写臂 + pax_stream 流式物化切 v5 + LazyPaxSource v5 适配。idx

## e4cf35c
- 文件：plans/upstream-issue-2-membership-dynfilter.md
- 摘录：> 数据来源：pks-db S13 六点 trace + 多轮 A/B（2026-08-31，main e4cf35c；含归因修正）
- 候选：无（窗口内无主题匹配——需扩大窗口或纯人工）

统计：112/121 条给出候选映射
## 自动确认执行记录（2026-09-26）

- 高置信自动替换：8 条（判据：Top1 重叠≥40% 且领先 Top2≥15pp 且对象存活）
  - `c9923435` → `98707a35`（57% vs 19%）
  - `d7ef494c` → `21814227`（67% vs 40%）
  - `201e425f` → `761927b3`（70% vs 40%）
  - `6cb148fd` → `58706e1c`（74% vs 39%）
  - `ab2571d8` → `d4523bd2`（46% vs 27%）
  - `f99919a3` → `c993ebb6`（52% vs 29%）
  - `b466b6b5` → `f6d85ab6`（61% vs 18%）
  - `b78f59c7` → `47baa2f3`（61% vs 27%）
- 低置信留人工：113 条
  - `4d25c563`：top1=45% top2=38% 断崖不足或对象失效
  - `ee51bcd2`：top1=29% top2=18% 断崖不足或对象失效
  - `669993fa`：top1=29% top2=18% 断崖不足或对象失效
  - `536b956b`：top1=29% top2=18% 断崖不足或对象失效
  - `035344d6`：top1=26% top2=21% 断崖不足或对象失效
  - `078529ba`：top1=26% top2=21% 断崖不足或对象失效
  - `6ce52a04`：候选不足2条或无匹配
  - `6bb96567`：top1=47% top2=47% 断崖不足或对象失效
  - `fabd0a3a`：top1=34% top2=34% 断崖不足或对象失效
  - `d5289c79`：top1=31% top2=28% 断崖不足或对象失效
  - `aa60286a`：top1=32% top2=29% 断崖不足或对象失效
  - `d4599898`：top1=28% top2=24% 断崖不足或对象失效
  - `4fd715fa`：top1=28% top2=24% 断崖不足或对象失效
  - `e85a4aa5`：top1=29% top2=27% 断崖不足或对象失效
  - `03c3d9d5`：top1=29% top2=28% 断崖不足或对象失效
  - `bd9abb34`：top1=37% top2=31% 断崖不足或对象失效
  - `cad284c5`：top1=28% top2=27% 断崖不足或对象失效
  - `8048874a`：top1=32% top2=27% 断崖不足或对象失效
  - `3b75778f`：top1=40% top2=34% 断崖不足或对象失效
  - `7811db67`：top1=45% top2=40% 断崖不足或对象失效
  - `e4bb43c4`：top1=24% top2=21% 断崖不足或对象失效
  - `614020fc`：top1=24% top2=21% 断崖不足或对象失效
  - `3a996853`：top1=32% top2=26% 断崖不足或对象失效
  - `3d314712`：top1=33% top2=30% 断崖不足或对象失效
  - `90f99279`：top1=36% top2=28% 断崖不足或对象失效
  - `cb0dba82`：top1=58% top2=46% 断崖不足或对象失效
  - `4a7d9fda`：top1=21% top2=16% 断崖不足或对象失效
  - `41df967a`：top1=21% top2=16% 断崖不足或对象失效
  - `6c651570`：top1=21% top2=21% 断崖不足或对象失效
  - `0af8ec5c`：top1=21% top2=21% 断崖不足或对象失效
  - `b3f6ad21`：候选不足2条或无匹配
  - `f884d0a1`：候选不足2条或无匹配
  - `938fc092`：top1=26% top2=26% 断崖不足或对象失效
  - `22d79298`：候选不足2条或无匹配
  - `40ba3856`：候选不足2条或无匹配
  - `38467fb3`：候选不足2条或无匹配
  - `3419f667`：候选不足2条或无匹配
  - `bc6f1d9e`：top1=38% top2=29% 断崖不足或对象失效
  - `c4259238`：top1=37% top2=17% 断崖不足或对象失效
  - `4332b230`：top1=37% top2=17% 断崖不足或对象失效
  - `d9fd2839`：top1=43% top2=39% 断崖不足或对象失效
  - `facd924a`：top1=34% top2=32% 断崖不足或对象失效
  - `b3776b9a`：top1=24% top2=19% 断崖不足或对象失效
  - `c1de06e7`：top1=34% top2=20% 断崖不足或对象失效
  - `66eaba30`：top1=22% top2=19% 断崖不足或对象失效
  - `cf2a0178`：top1=28% top2=26% 断崖不足或对象失效
  - `6ad52895`：top1=43% top2=40% 断崖不足或对象失效
  - `fcc641a8`：top1=35% top2=33% 断崖不足或对象失效
  - `c169d63c`：top1=34% top2=30% 断崖不足或对象失效
  - `0760ae4f`：top1=37% top2=37% 断崖不足或对象失效
  - `8f9711a0`：top1=25% top2=25% 断崖不足或对象失效
  - `d9fdcb72`：top1=49% top2=37% 断崖不足或对象失效
  - `6c1437be`：top1=38% top2=34% 断崖不足或对象失效
  - `36763be8`：top1=30% top2=30% 断崖不足或对象失效
  - `7120f273`：top1=34% top2=26% 断崖不足或对象失效
  - `aeb5dc51`：top1=42% top2=38% 断崖不足或对象失效
  - `69bdffff`：top1=25% top2=22% 断崖不足或对象失效
  - `e326611c`：top1=25% top2=22% 断崖不足或对象失效
  - `b561cd42`：top1=39% top2=36% 断崖不足或对象失效
  - `f84f8085`：top1=35% top2=32% 断崖不足或对象失效
  - `dd01c674`：候选不足2条或无匹配
  - `b1285d1e`：候选不足2条或无匹配
  - `5a513404`：候选不足2条或无匹配
  - `614c28b0`：top1=37% top2=16% 断崖不足或对象失效
  - `d21e53fa`：top1=37% top2=16% 断崖不足或对象失效
  - `a5d41460`：top1=37% top2=16% 断崖不足或对象失效
  - `2ad30873`：top1=32% top2=26% 断崖不足或对象失效
  - `31d29ff3`：top1=32% top2=26% 断崖不足或对象失效
  - `96bf3a5d`：top1=32% top2=26% 断崖不足或对象失效
  - `a4157778`：top1=26% top2=18% 断崖不足或对象失效
  - `3e9abb58`：top1=26% top2=18% 断崖不足或对象失效
  - `a08dfac0`：top1=26% top2=18% 断崖不足或对象失效
  - `c18433b9`：top1=26% top2=18% 断崖不足或对象失效
  - `0c7337442960c0ce`：top1=26% top2=18% 断崖不足或对象失效
  - `e788ff5f`：top1=24% top2=17% 断崖不足或对象失效
  - `fd2b93ab`：top1=24% top2=17% 断崖不足或对象失效
  - `11ec62c2`：top1=24% top2=17% 断崖不足或对象失效
  - `581b7eee`：top1=24% top2=17% 断崖不足或对象失效
  - `23f9d2dc`：top1=34% top2=27% 断崖不足或对象失效
  - `24426a43`：top1=27% top2=24% 断崖不足或对象失效
  - `44a5de4e`：top1=28% top2=24% 断崖不足或对象失效
  - `83fbae5a`：top1=20% top2=18% 断崖不足或对象失效
  - `0458df7e`：top1=25% top2=23% 断崖不足或对象失效
  - `966a24c3`：top1=20% top2=20% 断崖不足或对象失效
  - `bea7c928021a`：top1=25% top2=25% 断崖不足或对象失效
  - `bb9d944f`：top1=36% top2=33% 断崖不足或对象失效
  - `3add4ac5`：top1=52% top2=38% 断崖不足或对象失效
  - `6dc9aae5`：top1=48% top2=45% 断崖不足或对象失效
  - `7561e43b`：候选不足2条或无匹配
  - `1ab73d49`：top1=25% top2=25% 断崖不足或对象失效
  - `825745f8`：top1=29% top2=29% 断崖不足或对象失效
  - `9d07ba74`：top1=34% top2=32% 断崖不足或对象失效
  - `ec95d9a5`：top1=17% top2=16% 断崖不足或对象失效
  - `22bd43f4`：top1=44% top2=42% 断崖不足或对象失效
  - `200b43a7`：top1=20% top2=20% 断崖不足或对象失效
  - `827ea3e1`：top1=32% top2=19% 断崖不足或对象失效
  - `0a8f695a`：top1=29% top2=17% 断崖不足或对象失效
  - `b00a51f3`：top1=49% top2=44% 断崖不足或对象失效
  - `8c22038b`：top1=22% top2=19% 断崖不足或对象失效
  - `cd84a548`：top1=32% top2=30% 断崖不足或对象失效
  - `fb07028`：候选不足2条或无匹配
  - `c2fbfd4`：候选不足2条或无匹配
  - `59ed419a8471c958`：top1=22% top2=20% 断崖不足或对象失效
  - `ef1ffd49`：top1=27% top2=19% 断崖不足或对象失效
  - `16aad4e`：top1=24% top2=23% 断崖不足或对象失效
  - `1e3a8bf6`：top1=17% top2=16% 断崖不足或对象失效
  - `aee9964fc1a12aa8`：top1=28% top2=26% 断崖不足或对象失效
  - `681edf34d206965e86b3e94f536e4246`：top1=18% top2=17% 断崖不足或对象失效
  - `47c1fd78`：top1=25% top2=25% 断崖不足或对象失效
  - `dba349b24`：top1=35% top2=33% 断崖不足或对象失效
  - `9fc7a4d`：候选不足2条或无匹配
  - `9c660467`：top1=49% top2=45% 断崖不足或对象失效
  - `e4cf35c`：候选不足2条或无匹配
- 文档替换发生：14 处 / 10 文件
