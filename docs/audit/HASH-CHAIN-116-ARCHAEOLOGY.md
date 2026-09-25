# 哈希审计链失效引用考古底账（BATCH-46 ⑤轮，2026-09-25）

提取口径：docs/plans + docs/audit 的 .md，7-40 位 hex 词符，排除纯数字（复现 BATCH-42）
TOTAL=258 LIVE=137 DEAD=121

## 4d25c563
- 文件：plans/dsqp-v16-conformance-gap-matrix.md
- 摘录：| cov_r6_protocol_tests | 33/34 | test_update_inc $inc 语义变更存量（commit 4d25c563 已记录） |

## c9923435
- 文件：plans/plan24.md;plans/plan29-streaming-execution.md;plans/plan38-policy-observability-delegation.md
- 摘录：> `c9923435`**（JWT/OAuth Token 面，JwtAuthHook 插件式）；**P1 轨 B =

## ee51bcd2
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。

## 669993fa
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。

## 536b956b
- 文件：plans/plan24.md;plans/plan38-policy-observability-delegation.md
- 摘录：> S1 EXPLAIN `ee51bcd2` / S2 EAV 委派 `669993fa` / S3 条件脱敏 `536b956b`）。

## 035344d6
- 文件：plans/plan25.md;plans/plan34-workspace-crate-split.md
- 摘录：| B2-1★ | **恢复回归编译（默认不移出）**，分两路：① `tests/bughunt/` 51 个 → 迁回 src/ 原模块（git mv 回 + 恢复 `#[cfg(test)] mod` 声明 + **改语义名**）；② `tests/audit_archive/` 87 个集成式 → `[[test

## 078529ba
- 文件：plans/plan25.md;plans/plan34-workspace-crate-split.md
- 摘录：| B2-1★ | **恢复回归编译（默认不移出）**，分两路：① `tests/bughunt/` 51 个 → 迁回 src/ 原模块（git mv 回 + 恢复 `#[cfg(test)] mod` 声明 + **改语义名**）；② `tests/audit_archive/` 87 个集成式 → `[[test

## 6ce52a04
- 文件：plans/plan25.md
- 摘录：| B2-2 | 错误消息多语言迁移：错误码枚举（`PksError::code()`，S1 ✅ 已随 6ce52a04 入库）→ 生产串英文化 → zh_CN 目录 → **断言改错误码**（97 活跃 + 恢复回归的归档区） | ✅ 方案 A 已确认；✅ S2 盘点完成（488 串/113 文件，mcp 域 47 

## 6bb96567
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **0.1 dashboard 嵌入接线** ✅ `6bb96567`：build.rs `gen_dashboard_manifest` 动态枚举 dist（Vite hash 名适配）→ `http_static.rs` serve_asset/serve_index + SPA fallback（`is_sp

## fabd0a3a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **0.2 storage stats/test 接线** ✅ `fabd0a3a`：handler 已存在（`src/mcp/admin/storage.rs:98/:210`），补 `admin/mod.rs` 声明 + http.rs 路由。

## d5289c79
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **1.2 apply_config 增量 diff 应用** ✅（随 `d5289c79` 入库）：diff 新旧快照只调变化字段的 setter；部分失败收集返回 partial 报告（已应用清单+失败原因），不再 `?` 早退；`revert_failed_fields` 失败字段回退旧值。

## aa60286a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2a `security.rls_mode` → `set_rls_mode` ✅ `aa60286a`（B 类全管控链路：权限门+审计随 1.3/1.4 复用，engine 层只生效）；~~batch_buffer_kb~~（已降级 C，见§2——实际消费者是 CAMAL 自适应调优器，静态热切换与 tuner 

## d4599898
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2c semantic_cache.max_entries ✅（源码随 `d4599898`、测试 `4fd715fa`）：`MAX_ENTRIES_RUNTIME` 原子覆盖（0=回落 λ-Tune 调参基线——store/search.rs 每次搜索刷 set_max_entries，静态热切换会被覆盖，故取覆

## 4fd715fa
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2c semantic_cache.max_entries ✅（源码随 `d4599898`、测试 `4fd715fa`）：`MAX_ENTRIES_RUNTIME` 原子覆盖（0=回落 λ-Tune 调参基线——store/search.rs 每次搜索刷 set_max_entries，静态热切换会被覆盖，故取覆

## e85a4aa5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2d security 段 B 类其余项 ✅ `e85a4aa5`（**前置核验改判 C 类**：tls_min_version 零消费——TLS 服务端未实现；actuate_whitelist 运行时零读取点；key_zeroize 由 zeroize crate 编译期决定。热改从静默 unwired 升级为

## 03c3d9d5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 2e learning 段 ✅ `03c3d9d5`（核验：纯预留——TransqlEngine/UnifiedLearner 构造硬编码默认值，5 个学习率字段无消费点。engine unwired 文案改 reserved；Config.tsx 标注；PerformanceTuning 新增"检索侧读参数"卡片

## bd9abb34
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.1 ✅ `GET /api/config/effective`：生效值 + 来源层（default/toml|env/runtime 三层合并；ConfigHierarchy 的 instance/table 零运行时消费，诚实返回空并 note 说明）——bd9abb34；fields 为扁平点路径键（如 `

## cad284c5
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.2 ✅ Config.tsx 来源徽标 + runtime 覆盖警告——cad284c5；FieldRow/NestedField 渲染 SourceBadge（三色+title），runtime_overrides 非空时顶部警告条"原子覆盖压制配置基线与自适应调参，重启后回落"；加载失败静默降级

## 8048874a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.3 ✅ 集群 nodes 拓扑管理——前置核验定案：Raft 成员无运行时变更 API（build 时固化）→ 拓扑/身份/rf/mode/enabled/cdc/cache 六组 **C 类明确拒绝**（class-C 错误+回退，假热切换清零）；auto_split/auto_scale/threshold

## 3b75778f
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.4 ✅ 限流：RateLimiter window/max_requests 原子覆盖（0=回落 [rate_limit] 段基线，max_clients/cleanup 构建期定死）+ PksConfig [rate_limit] 段 + GET/PUT /api/limits（GLOBAL_LIMITER 

## 7811db67
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.5 ✅ 监控：MonitoringSystem slow_query_threshold_ms 原子覆盖（0=回落基线；enable_* 与 logger/tracer 构建绑定不热调）+ GET/PUT /api/monitoring + Overview 内联面板——7811db67

## e4bb43c4
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.8 ✅ hook 挂载只读视图：`GET /api/hooks`（hooks 数组 + 10 挂载点静态表 MOUNT_POINTS，before_gate 唯一可短路）——后端 e4bb43c4 + Settings 钩子面板（count 徽标 + 插件 chips + 挂载点折叠）——前端 614020fc

## 614020fc
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 3.8 ✅ hook 挂载只读视图：`GET /api/hooks`（hooks 数组 + 10 挂载点静态表 MOUNT_POINTS，before_gate 唯一可短路）——后端 e4bb43c4 + Settings 钩子面板（count 徽标 + 插件 chips + 挂载点折叠）——前端 614020fc

## 3a996853
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ GPU 阈值补 scan_bytes/reduce（3a996853：setter 扩 2 参 + GET/PUT/回显透出，Gpu.tsx 动态渲染自动跟上）

## 3d314712
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ EmbedPlayground 内联 embed.cache/fallback 折叠配置区（3d314712：读 GET /api/config · 存 PUT /api/config；apply_config_diff 补 embed unwired 臂消除静默假热切换）

## 90f99279
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- ✅ Settings 服务端启动参数只读面板（90f99279：GET /api/system/env 8 项 bool 化 + 表格面板）

## d7ef494c
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- `GET /api/audit` 收编 admin::audit 移出 datafusion-integration 门（d7ef494c）

## 201e425f
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- **审计落表三处静默断链**（201e425f）：① builder 路径（open_path/open_memory）audit_manager 从不 attach_storage → 全部审计只打 debug 日志不落表（注释撒谎："传入 from_components attach storage"从未发生）

## cb0dba82
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：- 测试 fixture 修复（cb0dba82）：S23.1 匿名 DML fail-closed 后 protocol_audit_log 5 测试红（exec_as_admin 模式对齐 db_stress.rs）

## 4a7d9fda
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：**全页导航走查（33 路由，用户反馈驱动追加，2026-08-22 第二轮）**：附录 B 之外全部页面逐页 goto + 错误文案扫描——29 路由零错误；4 页抓出真问题（4a7d9fda 修复）：external-sources / data-integration / migration-tasks / mi

## 41df967a
- 文件：plans/plan26-dashboard-config-completion.md
- 摘录：**全页导航走查（33 路由，用户反馈驱动追加，2026-08-22 第二轮）**：附录 B 之外全部页面逐页 goto + 错误文案扫描——29 路由零错误；4 页抓出真问题（4a7d9fda 修复）：external-sources / data-integration / migration-tasks / mi

## 6c651570
- 文件：plans/plan26-dashboard-config-completion.md;plans/plan31-dashboard-datamgmt.md
- 摘录：**DSQP 协议切换（用户反馈"好多 Invalid Request /dsqp"，2026-08-22 第三轮，6c651570）**：rmcp 收割（0af8ec5c）后 `/dsqp` 只收原生 DSQP JSON（顶层 operation），前端 dsqp.ts 仍发 JSON-RPC tools/call 

## 0af8ec5c
- 文件：plans/plan26-dashboard-config-completion.md;plans/rmcp-spike-checklist.md
- 摘录：**DSQP 协议切换（用户反馈"好多 Invalid Request /dsqp"，2026-08-22 第三轮，6c651570）**：rmcp 收割（0af8ec5c）后 `/dsqp` 只收原生 DSQP JSON（顶层 operation），前端 dsqp.ts 仍发 JSON-RPC tools/call 

## b3f6ad21
- 文件：plans/plan27-columnar-arrow-zerocopy.md
- 摘录：- 前提已就绪：第 4/5 个静默正确性 bug（b3f6ad21 / f884d0a1）修复后，

## f884d0a1
- 文件：plans/plan27-columnar-arrow-zerocopy.md
- 摘录：- 前提已就绪：第 4/5 个静默正确性 bug（b3f6ad21 / f884d0a1）修复后，

## 938fc092
- 文件：plans/plan29-streaming-execution.md;plans/rmcp-spike-checklist.md
- 摘录：- gap_analysis §4 两项 P0：①PAX→Arrow 麻拷贝已由 **plan27**（938fc092）完成；

## 22d79298
- 文件：plans/plan30-columnar-zone-map-pruning.md
- 摘录：## 2. 现状核验（2026-08-22 HEAD 22d79298 锚点；行号会漂移，以符号为准）

## 40ba3856
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan34-workspace-crate-split.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：

## 38467fb3
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：

## 3419f667
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 交付记录（2026-08-23，5 笔提交 40ba3856/38467fb3/3419f667/05365150/+前端）**：

## bc6f1d9e
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**轮 2.1 第 6 笔（bc6f1d9e，集成测试 + 敏感表拦截）**：

## c4259238
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：完整版：基建 + 全站迁移两笔提交 c4259238/4332b230，见下交付记录）

## 4332b230
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：完整版：基建 + 全站迁移两笔提交 c4259238/4332b230，见下交付记录）

## d9fd2839
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan33-rotation-clustering.md
- 摘录：`cargo check --lib` 零错误；随后两笔提交落账（d9fd2839 relations 透传 /

## facd924a
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan32-pax-zerocopy-arrow-sharing.md
- 摘录：facd924a AlertWebhookHook）。**未完**：6 个新单测（metrics 3 + alert 3）+

## b3776b9a
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：- **P1 ECharts 仪表盘** ✅ 第一波 2026-08-23（b3776b9a，等编译窗口浏览器实测）：

## c1de06e7
- 文件：plans/plan31-dashboard-datamgmt.md
- 摘录：**第二波** ✅ 2026-08-23（c1de06e7）：审计页操作分布环形图 + 事件时间线

## 66eaba30
- 文件：plans/plan31-dashboard-datamgmt.md;plans/plan34-workspace-crate-split.md
- 摘录：仅 +3KB（按需引入只补 BarChart）。**第三波** ✅ 2026-08-24（66eaba30）：

## cf2a0178
- 文件：plans/plan33-rotation-clustering.md
- 摘录：（同事 plan34 S1-3 提交 cf2a0178 的坑）：`PksError::Reqwest/Calamine`

## 6ad52895
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6ad52895` | entity 域迁入 pks-common（15 文件 git mv + 原位 re-export）+ postcard skip_serializing_if 修复（FieldDef::max_length，非自描述格式陷阱） | #7 |

## 6cb148fd
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6cb148fd` | WalEntry/WalOpType/LSN newtype 族下沉 pks-common::wal | — |

## fcc641a8
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `fcc641a8` | Principal + CURRENT_PRINCIPAL task-local 下沉 + **pks-hooks crate 诞生**（PksHook trait + HookRegistry，仅依赖 common） | — |

## c169d63c
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| 同事 `c169d63c` | 工作区全量入库（收走 value/decimal 下沉批，注明 plan34 配套） | — |

## 0760ae4f
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `0760ae4f` | **pks-plugin-core crate 诞生**（Plugin/PluginRegistry/能力 trait 契约层）+ Any 通道 trait 反转；storage_config.rs（BitcaskConfig/CamalParamsCache）下沉 | #4（#12 方向

## 8f9711a0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `8f9711a0` | 批 B：io_util 下沉（fsync 范式 5 函数，原位薄 re-export）+ Embed 三类型下沉（TableEmbedConfig/EmbedCacheConfig/EmbedFallbackConfig）；EmbedGlobalConfig 因八字段引用留守 EmbedS

## d9fdcb72
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `d9fdcb72` | tests/ 四目标编译修复（with_defaults→registry_defaults ×11 + Dsqp/SmCrypto 默认 PluginExt）；运行失败 6 项全部归因 pre-existing | — |

## 6c1437be
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `6c1437be` | **pks-obs crate 诞生**（metrics/net_guard×2/monitoring×7/k8s，仅依赖 common+tracing/chrono）——S1 四契约 crate 收口；随迁复活 metrics_tests 死文件并修 uptime 整秒截断断言 | — 

## 36763be8
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `36763be8` | **pks-gpu crate 诞生**：src/storage/gpu 22 文件整域 git mv（Vulkan 管线/GpuExecutor 路由/动态阈值/RL 调优）+ naga build.rs 与 9 个 .comp shader 随迁；SM 面（batch_sm2/sm3/

## 7120f273
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `7120f273` | **pks-crypto crate 诞生**：src/crypto 113 文件 22.9K 行整域 git mv + sm_api_gpu 随迁（#2 终态：pks-crypto → pks-gpu 单向）；5 跨域测试留根（S3 随 crypto_guard 归位）；6 featur

## aeb5dc51
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：| `aeb5dc51` | **pks-fulltext crate 诞生**：bm25（index/rrf/predictor）+ tokenizer 14 文件纯算法域 git mv；hybrid/tests/bench 留根（HybridSearcher 硬依赖 vector 域，S3 随 pks-vector

## 69bdffff
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 处，全部实现早于断言、断言未同步，本批零改动两文件）：round27_tokenizer ×2（035344d6 07-04 下划线定分隔符 vs 69bdffff 08-13 断言保留）、plan0_bm25 df=0（A46 query expansion 扩展词命中已索引词

## e326611c
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 处，全部实现早于断言、断言未同步，本批零改动两文件）：round27_tokenizer ×2（035344d6 07-04 下划线定分隔符 vs 69bdffff 08-13 断言保留）、plan0_bm25 df=0（A46 query expansion 扩展词命中已索引词

## b561cd42
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- `diskann_build_multiple_search_topk` 失败（diskann_index_tests.rs:187，确定性复现 3/3）：断言 PQ 近似搜索 top-1 精确性（期望距离 0 的自身向量），但 `DiskAnnIndex::search` 是 PQ 近似（无精确重排，rerank

## f84f8085
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- pre-existing 台账（3 笔）：① edge_props 死字段（f84f8085 07-31 诞生即死，git grep 零消费者，crate 化后 dead_code warning 显形，同 S2-1 encode_i64_ordered）② embedding 9 测试断言漂移（c169d63c 

## dd01c674
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：S3-a 段收口裁定（2026-08-24，a3~a7 五批窗口期定稿；a3~a5 已于同日验收销账 + commit `dd01c674`/`b1285d1e` 落库）：

## b1285d1e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：S3-a 段收口裁定（2026-08-24，a3~a7 五批窗口期定稿；a3~a5 已于同日验收销账 + commit `dd01c674`/`b1285d1e` 落库）：

## 5a513404
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **验收销账（2026-08-24 晨，bench 05:50 结束后窗口）**：check 抓出静态盲区 3 处（ColumnarChunk 词序陷阱、utils:: 相对路径、SmallStr/HashMap/Value import）+ 连坐面 2 笔（ChunkColumn/ColumnarChunk ~3

## 614c28b0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误

## d21e53fa
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误

## a5d41460
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **mcp_dsqp_routing_attack_tests 6 失败台账（2026-08-24 晨归因闭环，临时诊断测试实测拿到真实 Err）**：delete_with_empty_filters / delete_with_specific / insert_ttl×2 / nosql_ne×2——真实错误

## 2ad30873
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞

## 31d29ff3
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞

## 96bf3a5d
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#4 补刀落账（2026-08-24 晚，dep_map 复跑揪出的残环，2 commit）**：S1 破环#4 落 pks-plugin-core 时把 index.rs（IndexPlugin trait）留根包，理由"依赖 TypedColumn 列存内核类型"——dep_map 复跑发现该理由是**类型阻塞

## a4157778
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _

## 3e9abb58
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _

## a08dfac0
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _

## c18433b9
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _

## 0c7337442960c0ce
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**#12 破环落账（2026-08-24 晚，两批 2 commit，13 环最大件至此破 7/13）**：dep_map 初跑记 "storage→protocol 36 / protocol→storage 5，最大工程量"——实查后大幅缩水：36 处中 13 处是 round*/debug* 测试伪装者（无 _

## e788ff5f
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2

## fd2b93ab
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2

## 11ec62c2
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2

## 581b7eee
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**同事批次代提交（2026-08-24 深夜，4 commit，用户授权）**：同事窗口关闭、38 文件已完成未提交且全部撞在 plan34 待动热区上（error.rs/datafusion 13/pax 8/config/system_tables）。按文件性质分四组代提交：①`e788ff5f` i18n B2

## 23f9d2dc
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#6**（`23f9d2dc`）：记账 5+4 处实查双向各 2~4——ObjectStoreConfig 下沉 pks_common::storage_config（与 BitcaskConfig 同居）；BitcaskParams 别名改直引（S1 下沉的漏网尾巴，pks_common 里别名早已备好）；E

## 24426a43
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#5**（`24426a43`）：预案"TxnSessionRegistry 挪 engine 侧"实查不可行——它深依赖 PksSessionContext（datafusion 域），挪走只是换符号续环。改 **Any 槽位擦除**：PksDb 持 `OnceLock<Arc<dyn Any + Send 

## 44a5de4e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：- **#9**（`44a5de4e`）：预案"router trait 反转"实查无必要——反向 5 处全部集中在 handler.rs 一个文件，它本质是 /api/sql HTTP 入口胶水（唯一生产消费者 mcp/http_sql.rs），git mv 挪 `src/mcp/sql_http_handler.r

## 83fbae5a
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**S3-c 画像 + 批1 binary_codec 下沉（2026-08-24，画像 83fbae5a / 批1 本 commit）**：画像三大裁定——①storage 生产面对未 crate 化域零真实依赖（12 处可疑全定性：6 死文件+4 破环有意 shim+1 root 转发+1 文档注释）；②真身 = 

## 0458df7e
- 文件：plans/plan34-workspace-crate-split.md
- 摘录：**S3-c 批2 pks-bitcask 落地（2026-08-24，两笔 0458df7e + 本 commit，workspace 第 16 员）**：画像三大随行裁定先行——①learned_index_pla 已是 shim（region/types/sorted_index.rs 改引 pks_learne

## 966a24c3
- 文件：plans/plan35-dsqp-protocol-spec.md;plans/plan37-dsqp-v16-intent-gate.md
- 摘录：（plan37 v1.6 定稿 966a24c3 已入库 2512 行——独立成文实质达成；不再另立

## bea7c928021a
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：> 计划原文：`.zcode/plans/plan-sess_970ff85e-ad1c-4b07-b3e6-bea7c928021a.md`（三轮审计后定稿）。

## bb9d944f
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S0 | 看门狗 `\Memory\Available Bytes` 口径（FreePhysicalMemory 不含 standby list，mmap 重负载误杀健康轮） | bb9d944f |

## 3add4ac5
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S2 | 惰性块扫描 opt-in 全链路：`PaxBackend::open_path_lazy`（mmap + idx 按需解压单块即弃）+ `scan_columns_iter` + 流式 `PksScanExec`；eager-vs-lazy 差分测试为验收门 | 3add4ac5 |

## 6dc9aae5
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S1a/S3 接线 | `PksDbBuilder::with_pax_lazy_open` + `PksDb::open_path_lazy`（含 recover_from_disk）+ `PksSessionContext::new_with_runtime`（FairSpillPool + DiskManag

## ab2571d8
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录：| S1a+S3+S4 bench 面 | `tpch_dataset.rs` 8 表流式物化 + 指纹复用；bench dataset/lazy/溢写环境默认开；diff 八表流式化 + 同源地板；**首物化 rename 句柄死锁终修（直写 final_dir）** | ab2571d8 |

## 7561e43b
- 文件：plans/plan36-tpch-persist-ooc.md
- 摘录："根治"，zstd 档问题仍在（Q21 专项见 7561e43b 探针）。单点：Q1

## 1ab73d49
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> **前置**：plan34 拆分已闭合（feature 转发修复 1ab73d49）；registry 已申报 v1.6 版本号（未申报意图闸门能力）

## 825745f8
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ① `825745f8` 三缺陷修复——策略写入即丢（set 走 bitcask ensure_namespace 只建热区，独立 store 回源 scan 静默 None；同 store 缓存命中造成测试假绿）/ IntentDefenseHook 死代码（零构造点）→ 接线 build_hook_regist

## 9d07ba74
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ② `9d07ba74` v1.6 收尾六项——token 生命周期审计入链（原 audit:None 全落 debug 日志）/ L3 verify 档 StaticTicketVerifier（五维校验）/ internal call 整链预检 + meta 透传（saga/serial/parallel 三处

## ec95d9a5
- 文件：plans/plan37-dsqp-v16-intent-gate.md
- 摘录：> ③ `ec95d9a5` 收尾验证三件 + 两个真 bug——**确认重放链路断链**（delete.rs:61 二次空 filters 检查无持戳豁免，token 消费成功后永远 error；S1 组件单测从未走通 e2e 链路）/ **整链预检判据错误**（用放行戳判据但外层 Saga 永不持戳，带 why 也

## 22bd43f4
- 文件：plans/plan38-pax-v5-typed-encoding.md;plans/plan46-pax-final-format.md
- 摘录：- **已入库**（22bd43f4 读路径簇）：v5 FORBP 写/读全链（`try_build_v4_frame`

## 200b43a7
- 文件：plans/plan38-policy-observability-delegation.md
- 摘录：> 前置：plan24 P0a/P0b/P1-A/P1-B 已全部落地（P0b = `c9923435`，P1-B = `200b43a7`）。

## 827ea3e1
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：#### S12 扫描 metrics 补挂 + S11 减法账修正（2026-08-30，827ea3e1）

## 0a8f695a
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：§12.5 的 **Q17 -53%（87.8→41.7ms）不可复现**：同 exe（0a8f695a）复跑

## f99919a3
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：三张 issue 草稿全部落盘（f99919a3）：

## b00a51f3
- 文件：plans/plan39-scan-consumption-chain.md;plans/plan43.md
- 摘录：- 配套：pks 侧 ChunkColumn::null_count()（b00a51f3）喂统计——PR 合并后我们

## b466b6b5
- 文件：plans/plan39-scan-consumption-chain.md;plans/plan43.md;plans/plan44-duckdb-informed-perf.md
- 摘录：**修复**：PKS_NULL_STATS=1 opt-in（b466b6b5），默认关。

## 8c22038b
- 文件：plans/plan39-scan-consumption-chain.md
- 摘录：**验证终态**（门控版 exe 8c22038b，两轮独立复跑）：Q19 45.3/47.3 ✓ 回归

## cd84a548
- 文件：plans/plan40-hook-mountpoint-roadmap.md
- 摘录：> + 示例插件（cd84a548）+ RLS 读侧迁出 + before_batch/before_wal 零消费者

## fb07028
- 文件：plans/plan41-assets.md
- 摘录：- 首推：`fb07028`（834 文件 / 4503.8 万行）→ `c2fbfd4`（MANIFEST 指纹回填）；

## c2fbfd4
- 文件：plans/plan41-assets.md
- 摘录：- 首推：`fb07028`（834 文件 / 4503.8 万行）→ `c2fbfd4`（MANIFEST 指纹回填）；

## 59ed419a8471c958
- 文件：plans/plan41-assets.md
- 摘录：- MANIFEST.toml：每源许可/上游 commit/拉取日期/内容指纹（首版 tree 聚合 `59ed419a8471c958`）；sqlite-slt 的 upstream_commit 标 unknown（迁入自纯文件拷贝无 .git），**下次同步 gregrahn 上游时补 pin**；

## ef1ffd49
- 文件：plans/plan41-assets.md
- 摘录：**搬运**（2026-09-07）：sparse checkout（`--depth 1 --filter=blob:none --sparse test/sql`，上游 master `ef1ffd49`）→ `pks-corpus/external/duckdb-slt/`，**4040 个 .test / 72

## 16aad4e
- 文件：plans/plan41-sprints.md
- 摘录：- **构建实录**：WSL `/opt/sqlsmith` clone（第 3 次成功，前 2 次网络 EOF）+ cmake + make，依赖 cmake/libpq-dev/libpqxx-dev；二进制 `/opt/sqlsmith/build/sqlsmith`（16aad4e，2.4MB）。

## 1e3a8bf6
- 文件：plans/plan41-sprints.md
- 摘录：3. git 考古：8764b5ff（2026-09-04）提交了 pgwire_dml_tests **测试**，其 message 引用"配 1e3a8bf6 的 pks-pgwire-server"——**实现提交 1e3a8bf6 不存在于任何分支/stash/reflog 可达范围**（`git log 1e

## aee9964fc1a12aa8
- 文件：plans/plan41-sprints.md
- 摘录：- **🔴 重大发现（推翻本轮全部历史数据）**：本机全局 `CARGO_TARGET_DIR=D:\pks-cache\pks-db\target` 被 cargo-mutants scratch 继承——mutant 编译产物写进主 target，cargo fingerprint 检测**源码变化但产物路径相同*

## 681edf34d206965e86b3e94f536e4246
- 文件：plans/plan41-sprints.md
- 摘录：- sm4/mod.rs 8 测试：**GB/T 32907-2016 附录 A 标准向量**（key=plaintext → 681edf34d206965e86b3e94f536e4246）、CBC 往返/篡改填充拒/链式扩散、雪崩效应、批量常量时间路径一致性。

## b78f59c7
- 文件：plans/plan41-sprints.md
- 摘录：- **vector/persist.rs（+6，.pksv 持久化首覆盖）**：save/load 往返（向量+JSON 元数据逐条）/加载后搜索仍精确（最近邻 id 锚）/坏 magic 拒载/截断文件拒载/空 store 往返（dim 保留）/缺文件 IO 错。🔴-1 sync_all 落盘审计锚随行锚定。〔20

## 47c1fd78
- 文件：plans/plan41-sprints.md
- 摘录：- **主攻次序说明**：§11.86 三主攻（builder/engine_config/rls）中 builder.rs/engine_config.rs/lib.rs 正值同事 sha 验伪注释 WIP（`47c1fd78〔sha 验伪〕`标记，脏文件纪律不碰），本轮先攻唯一干净的 **rls.rs（733 行）

## dba349b24
- 文件：plans/plan44-duckdb-informed-perf.md
- 摘录：- DataFusion 本地 clone：`/f/datachain/datafusion`（HEAD dba349b24 = 我们的 PR 分支）。

## 9fc7a4d
- 文件：plans/plan44-duckdb-informed-perf.md
- 摘录：DF main（9fc7a4d）已吸收 hash 层字典修复（#24233 巨型 squash），Q2 型 +3% 已消；

## 9c660467
- 文件：plans/rmcp-spike-checklist.md
- 摘录：- `tests/audit_reports_24_27_regression.rs`：approx_cache get/put 签名在 9c660467 扩了 order_by/pagination/distinct 三参，测试没跟上（补 `&[]`/`None`/`false`）

## e4cf35c
- 文件：plans/upstream-issue-2-membership-dynfilter.md
- 摘录：> 数据来源：pks-db S13 六点 trace + 多轮 A/B（2026-08-31，main e4cf35c；含归因修正）
