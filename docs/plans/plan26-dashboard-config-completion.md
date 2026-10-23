# Plan 26：Dashboard 配置面补全 — 分类管控 + 地基先行

> 日期：2026-08-21。用户拍板：①安全类配置热切换采用**分类管控**；②范围取**修订版全量**（约 15-18 天，分 4 轮交付）。
> 前置分析：dashboard 配置面差距盘点（本文 §1）+ 上帝视角评审修订（吸收：热切换分类学前置、apply_config 增量化、配置变更审计、生效链路可视化、dashboard 嵌入载体、层级遮蔽）。

---

## 1. 差距分析结论（已逐项源码核验）

后端配置体系四层：pks.toml（`src/config/mod.rs:34` PksConfig 12 段）> env 覆盖（`src/config/env_override.rs:40`）> HTTP Admin API（`GET/PUT /api/config` 全量热切换）> 代码 builder。Dashboard 已有通用配置编辑器（Config.tsx）+ 7 个专门配置页。

真正的缺口分四类：

| 类别 | 性质 | 代表 |
|:---|:---|:---|
| A. 前后端断点 | bug 级：前端调用 404 | `PUT /api/crypto/sign`、`GET /api/crypto/env`、`/api/storage/stats\|test` |
| B. 假热切换 | bug 级：能保存不生效 | `apply_config`（`src/engine/config.rs:236`）只消费 bitcask 5 项，hnsw/bm25/semantic_cache/learning/security/batch_buffer_kb 只打 warn |
| C. 无入口配置域 | 功能缺失 | 限流/监控/WAL 窗口/分层阈值/RLS 运行时切换/会话策略/hook 视图/审计保留期 |
| D. 轻量增强+文档过时 | 体验债 | 审计开关、GPU 差 2 阈值、`docs/dashboards/00-config-gaps-index.md`（2026-08-09）的 P0/P1 已实现未更新 |

另有两个结构性缺陷被评审确认：
- **apply_config 原子性**：命令式逐项 setter + `?` 早退（第 N 项失败时前 N-1 项已生效但 ArcSwap 不落，留分裂态）+ 全量重放（改 1 项也重放全部 setter）。
- **部署断点**：dashboard 构建为单文件产物（vite.config.ts 注释"便于 include_bytes! 嵌入"）但 Rust 侧零嵌入代码，`dist/` gitignore——生产形态 dashboard 没进二进制。

## 2. 前置核验结论（2026-08-21 亲验，行号为当日 HEAD）

| 核验项 | 结论 | 位置 |
|:---|:---|:---|
| PUT /api/config 鉴权强度 | **单一 API key，无分级无角色**（`PKS_SERVER_API_KEY`，check_auth 唯一门槛）→ 1.4 需新增管理员凭证概念 | `src/mcp/http.rs:159`、`:638` |
| CryptoGuard 签名开关与审计链 | **相互独立**：audit_log.rs 零引用 crypto_guard，热关签名不破坏 SM3 审计链 → sign_enabled 归 **B 类可热调**；`set_sign_enabled(&mut self)` 已存在；到达路径 `McpServer.db(Arc<PksDb>) → PksDb.executor(Arc<DsqpExecutor>) → crypto_guard: Mutex<Option<CryptoGuard>>`（cfg crypto-gm 门控，关闭时为 `Mutex<Option<()>>`） | `src/storage/crypto_guard/guard.rs:40/:368-374`、`src/executor/state.rs:194-196`、`src/engine/mod.rs:31` |
| batch_buffer_kb 热调 | **不可行——由 CAMAL 自适应调优器管理**：`sync_camal_writer_params` 从 `CamalParamsCache.get_latest_camal_params()` 取值，静态热调会被 tuner 覆盖 → 从 2a 移除，UI 标注"CAMAL 自适应管理中" | `src/storage/bitcask/engine/mod_helpers.rs:26-52` |
| 静态文件服务 | http.rs 零静态服务能力，确认需新增 | grep include_bytes/html 零命中 |
| export_config getter 覆盖 | 模式确认：bitcask 5 项 + plugins 4 项有覆盖，新段接线须同步补 getter（回读值=生效值的验收依赖） | `src/engine/config.rs:201-219` |
| update_config 顺序 | `apply_config(&config)?` 在 `config_holder.store` 之前 → apply 早退即分裂态，确认 1.2 必要性 | `src/engine/config.rs:220-227` |
| rls_mode setter | 全局 `static RLS_MODE: AtomicU8` + `set_rls_mode`，真低风险 A→B 类接线 | `src/auth/owner_stamp.rs:100-108` |
| semantic_cache set_max_entries | `&mut self`（Arc 共享下不可达）→ 需内部可变性改造，中风险 | `src/storage/vector/semantic_cache/cache_core.rs:128` |
| GPU 阈值 | 后端 API 只暴露 7 个，差 scan_bytes/reduce（ENV-only） | `src/mcp/admin/gpu.rs:57`、`src/storage/gpu/thresholds.rs:31/:37` |

---

## 3. 热切换分类学（附录 A：PksConfig 12 段逐项归类）

分类定义：
- **A 可热调**：读侧/性能参数，改错不损数据与安全，回滚即恢复。
- **B 危险热调**：安全语义，可热调但须 **管理员凭证 + 变更审计 + 前端二次确认**。
- **C 不可热调**：结构参数/外部约束，UI 灰显 + "重启生效/CAMAL 管理/编译期决定"标注，运行时修改请求直接拒绝（明确错误码）。

| 段 | 配置项 | 类 | 理由 / 备注 |
|:---|:---|:---:|:---|
| bitcask | region_size_mb | A | 已接线（setter 存在） |
| bitcask | gc_threshold_regions / flush_interval_ms | A | 已接线 |
| bitcask | enable_encryption / crypto_provider | **B** | 已接线；改 provider 影响存量数据可读性——前端二次确认已有先例（Crypto.tsx） |
| bitcask | enable_compression | A | 已接线 |
| bitcask | batch_buffer_kb | **C** | CAMAL 自适应管理（核验结论§2），静态热调会被 tuner 覆盖 |
| hnsw | ef_search | A | 读侧参数，原子化后接线 |
| hnsw | m / m0 / ef_construction / dim / pq_m / level_mult / metric / search_patience | **C** | 结构参数，索引构建期定死，热改破坏索引一致性 |
| bm25 | k1 / b / delta / variant | A | 评分参数，查询时读取 |
| semantic_cache | similarity_threshold / max_entries / default_ttl_secs | A | 缓存行为参数；max_entries 需内部可变性改造 |
| semantic_cache | learning_rate / epsilon 系列 / reward_window | **C** | RL 训练超参，训练循环启动期消费，热调语义未定义（先标注预留） |
| learning | 五个学习率 | **C** | 同上，learning 段当前无运行时消费点（warn 文案改为"预留未消费"） |
| security | rls_mode | **B** | 全局 AtomicU8，一改全库生效——攻破端点=一键提权，必须权限门+审计 |
| security | tls_min_version | **B** | 对已建立连接语义未定义，仅对新连接生效——UI 须提示 |
| security | actuate_whitelist | **B** | 动态攻击面 |
| security | key_zeroize | **B** | 防护语义开关 |
| audit | enabled | A* | **核验修正（8-21）**：仅在启动期消费（`engine/config.rs:90` AuditLogManager::from_config 构造），apply_config 不处理 audit → 当前热切换不生效，前端 toggle 须待阶段 2 接线或标"重启生效" |
| audit | retention_days / archive_dir / gc_interval_secs | A* | 同上，启动期消费；接线排在 3.9 |
| plugins | 4 个开关 | **C** | 插件注册是启动期装配（registry），运行时改配置不重装插件——export_config 已从 registry 推导实际状态 |
| cluster | enabled / mode / replication_factor / auto_split* / auto_scale / cdc_enabled / compute_local_cache | **C** | 拓扑与复制因子是集群结构参数；nodes 增删涉及 Raft 成员变更（3.3 前置核验） |
| storage | cold_tier / object_store.* / rpc.* | **C** | 冷层后端实例化于启动期；S3 凭据类字段归 B（若做运行时轮换）——实施时按字段细分 |
| embed | provider / dimension / cache / fallback | A*/C 混合 | **核验修正（8-21）**：`config.embed` 全仓 grep 零命中——embed 段当前**运行时零消费**（仅 PksConfig 字段声明）。dimension 是结构参数(C)；cache/fallback 归 A*（须先接线才可热调）；阶段 4 前端项在接线前只能标"保存后重启生效" |
| version | — | 只读 | |

阶段 3 新增域归类：限流(A)、监控(A)、WAL/攒批窗口(A，调优参数)、Raft 日志(A)、分层阈值 hot/warm_budget(A)、cold_gc/retention(A)、会话策略 TTL/并发数(**B**，认证面)。

---

## 4. 阶段计划

### 阶段 0：载体与断点修复（轮 1）
- **0.1 dashboard 嵌入接线** ✅ `6bb96567`：build.rs `gen_dashboard_manifest` 动态枚举 dist（Vite hash 名适配）→ `http_static.rs` serve_asset/serve_index + SPA fallback（`is_spa_route` 排除 /api/ /metrics /health /mcp /dsqp /sql）；dist 缺失空清单+引导 JSON 不破编译。测试 `tests/plan26_dashboard_static.rs` 3 例。
- **0.2 storage stats/test 接线** ✅ `fabd0a3a`：handler 已存在（`src/mcp/admin/storage.rs:98/:210`），补 `admin/mod.rs` 声明 + http.rs 路由。
- **0.3 `PUT /api/crypto/sign`** ✅ `fabd0a3a`：admin/crypto.rs handler，走 `server.db.executor.crypto_guard`（Mutex<Option<CryptoGuard>>，注意 crypto-gm cfg 门控下 no-op 变体）。B 类：本阶段先接线，权限门随 1.4 补。
- **0.4 `GET /api/crypto/env`** ✅ `fabd0a3a`：只读返回各密钥 env **是否已配置的 bool**，绝不回传值。
- 验收：嵌入形态起服务 curl 四组端点 + Crypto/StorageTier 页面走通；`cargo check --lib` 零错误。

### 阶段 1：地基（轮 1）
- **1.1 本文档 + 分类学附录 A**（先文档后代码）。
- **1.2 apply_config 增量 diff 应用** ✅（随 `d5289c79` 入库）：diff 新旧快照只调变化字段的 setter；部分失败收集返回 partial 报告（已应用清单+失败原因），不再 `?` 早退；`revert_failed_fields` 失败字段回退旧值。
- **1.3 配置变更审计** ✅（随 `d5289c79` 入库）：`diff_config_fields` JSON 递归 diff → `record_config_change` 入审计线（handler 层记录——admin 入口层，参照 AccessLogHook on_access 归属逻辑）。
- **1.4 B 类权限门** ✅（随 `d5289c79` 入库）：`PKS_SERVER_ADMIN_API_KEY` + `admin_gate_from_header` 三态决策（Allow/DevAllowed/Deny），prod 无 admin key fail-closed；B 类字段清单 `is_b_class_field`（security.* 前缀 + bitcask 加密对）。

### 阶段 2：热切换接线（轮 2，按分类学分批独立提交）
- 2a `security.rls_mode` → `set_rls_mode` ✅ `aa60286a`（B 类全管控链路：权限门+审计随 1.3/1.4 复用，engine 层只生效）；~~batch_buffer_kb~~（已降级 C，见§2——实际消费者是 CAMAL 自适应调优器，静态热切换与 tuner 打架，前置核验结论）
- 2b hnsw.ef_search / bm25.k1/b ✅ `aa60286a`：读侧原子覆盖（`EF_SEARCH_RUNTIME` 0=回落构建期配置；`K1_RUNTIME`/`B_RUNTIME`），hnsw 8 搜索消费点 + bm25 GPU/CPU 评分路径全接线；覆盖优先于 auto_tune；delta/variant 维持 unwired（低频参数，有需求再接）
- 2c semantic_cache.max_entries ✅（源码随 `d4599898`、测试 `4fd715fa`）：`MAX_ENTRIES_RUNTIME` 原子覆盖（0=回落 λ-Tune 调参基线——store/search.rs 每次搜索刷 set_max_entries，静态热切换会被覆盖，故取覆盖优先语义）；insert 驱逐判断读点接线；threshold/ttl/rl 细化 unwired。~~`set_max_entries` 内部可变性改造~~（原子覆盖模式替代，无需改 &mut self 签名）
- 2d security 段 B 类其余项 ✅ `e85a4aa5`（**前置核验改判 C 类**：tls_min_version 零消费——TLS 服务端未实现；actuate_whitelist 运行时零读取点；key_zeroize 由 zeroize crate 编译期决定。热改从静默 unwired 升级为 failed 明确拒绝 + 回退，消除"改了以为生效"马甲）
- 2e learning 段 ✅ `03c3d9d5`（核验：纯预留——TransqlEngine/UnifiedLearner 构造硬编码默认值，5 个学习率字段无消费点。engine unwired 文案改 reserved；Config.tsx 标注；PerformanceTuning 新增"检索侧读参数"卡片承载 2a/2b/2c 四旋钮）
- 验收：**回读值=生效值**——export_config 对新段补 getter 覆盖；性能型参数不以行为变化为验收。⚠️ 2a/2b 已实现 diff 应用与原子生效；export_config 回读 getter 覆盖待补（当前 export 返回 ConfigHolder 快照，含热切换后新值——语义已一致，但 effective vs configured 的区分要等 3.1）。

### 阶段 3：生效可视化 + 新配置域（轮 3）
- 3.1 ✅ `GET /api/config/effective`：生效值 + 来源层（default/toml|env/runtime 三层合并；ConfigHierarchy 的 instance/table 零运行时消费，诚实返回空并 note 说明）——bd9abb34；fields 为扁平点路径键（如 `hnsw.ef_search`）→ {value, source}
- 3.2 ✅ Config.tsx 来源徽标 + runtime 覆盖警告——cad284c5；FieldRow/NestedField 渲染 SourceBadge（三色+title），runtime_overrides 非空时顶部警告条"原子覆盖压制配置基线与自适应调参，重启后回落"；加载失败静默降级
- 3.3 ✅ 集群 nodes 拓扑管理——前置核验定案：Raft 成员无运行时变更 API（build 时固化）→ 拓扑/身份/rf/mode/enabled/cdc/cache 六组 **C 类明确拒绝**（class-C 错误+回退，假热切换清零）；auto_split/auto_scale/threshold **A 类接线**（threshold 原子化 AtomicU64 + setter）——8048874a；Cluster.tsx 重构 A/C 双卡片（原"enabled 等支持热切换"文案是假话已纠正）；附带修 plan26_effective_config 并行竞态（RuntimeParamGuard）
- 3.4 ✅ 限流：RateLimiter window/max_requests 原子覆盖（0=回落 [rate_limit] 段基线，max_clients/cleanup 构建期定死）+ PksConfig [rate_limit] 段 + GET/PUT /api/limits（GLOBAL_LIMITER 进程级注册）+ Settings 面板——3b75778f
- 3.5 ✅ 监控：MonitoringSystem slow_query_threshold_ms 原子覆盖（0=回落基线；enable_* 与 logger/tracer 构建绑定不热调）+ GET/PUT /api/monitoring + Overview 内联面板——7811db67
- 3.6 ✅ WAL/攒批窗口——前置核验定案：①GroupCommitWal 的 BatchPolicy 构建期 move 进后台线程 → 原子化改造（BatchPolicyRuntime：max_batch/max_wait/flush_bytes_threshold/max_size，循环每轮重读，热调下一批生效）；②RaftLogStore::update_config 虽有（raft_log.rs:270）但 &mut self 经 Arc 不可达且每 shard 独立 store 无统一注册表 → Raft 日志攒批诚实不提供热调。访问链 SharedWal::as_local()（trait 默认方法向下转型）→ LocalSharedWal::inner()。GET/PUT /api/wal（PUT 0=解除覆盖；flush 的 0 是合法值"禁用字节触发"需专用 release；嵌入式无 shared_wal → running=false/409 诚实降级）；PerformanceTuning"WAL 与攒批"卡片。**测试抓出哨兵真 bug**：derive(Default) 给 flush 哨兵 AtomicUsize 填 0（应为 usize::MAX），未热调实例的 OPT-2 基线 4096 被误判"显式禁用"——手写 Default 修复
- 3.7 ✅ 会话策略——前置核验定案：TTL/每用户并发上限/freshness 窗口是 SessionStore 构造期字段（已颁发会话 expires_at 已烘入实例，运行时改不回溯）→ **C 类只读展示**（policy_snapshot，不提供热调端点）；会话列表/踢出 = 运行时管理操作 → 实现：list_sessions 脱敏（**不含 session_id——所有 id 共享字面前缀 pks_sess_{ts}，短前缀恒歧义、长前缀泄漏 token 熵，踢出句柄改用 seq 单调序号**）+ invalidate_by_seq + GLOBAL_SESSIONS OnceLock 进程级注册（3.4 limiter 同款模式）；GET /api/sessions、DELETE /api/sessions/{seq}（B 类 admin_gate 三态门）、POST /api/sessions/sweep；Settings 认证会话面板（表格式列表 + 二次确认踢出 + admin key 输入 + 清扫）。测试 4/4
- 3.8 ✅ hook 挂载只读视图：`GET /api/hooks`（hooks 数组 + 10 挂载点静态表 MOUNT_POINTS，before_gate 唯一可短路）——后端 e4bb43c4 + Settings 钩子面板（count 徽标 + 插件 chips + 挂载点折叠）——前端 614020fc
- 3.9 ✅ 审计保留期/GC——前置核验定案：**retention GC 的引擎接线已存在**（engine/config.rs retention_from_config → attach_storage_with_retention → start_retention_gc 后台线程），但为构建期接线（参数 move 进线程）→ audit 段运行时改动 apply_config_diff **class-C 明确拒绝**（否则假热切换：配置说 7 天、线程仍跑旧值）；enabled 仅文档语义（v2 审计始终建表落表）；GET /api/audit/status（计数 + retention 只读展示）+ POST /api/audit/verify（SM3 链完整性人工校验，断裂是数据状态非请求错误故 200 + chain_intact=false）+ AuditLog.tsx 状态卡（retention 徽标 + 校验按钮）。测试 3/3
- 通道统一：跨重启持久的（3.4/3.5/3.9）并入 PksConfig 走 PUT /api/config + persist；纯运行时调优独立端点不落盘

### 阶段 4：轻量增强 + 文档纠偏（轮 4）✅ 2026-08-22 完成（4.5 快照项已由阶段 5 交付——2026-09-06 全量验证回填，原"除外"注记过期）
- ✅ GPU 阈值补 scan_bytes/reduce（3a996853：setter 扩 2 参 + GET/PUT/回显透出，Gpu.tsx 动态渲染自动跟上）
- ✅ EmbedPlayground 内联 embed.cache/fallback 折叠配置区（3d314712：读 GET /api/config · 存 PUT /api/config；apply_config_diff 补 embed unwired 臂消除静默假热切换）
- ✅ Settings 服务端启动参数只读面板（90f99279：GET /api/system/env 8 项 bool 化 + 表格面板）
- ✅ 前端校验镜像——核验零缺口：Config.tsx `validateConfig()` 六条规则已与后端 validate() 一一对应
- ✅ feature 编译期门控项灰显——核验 Gpu.tsx 已消费 feature_enabled、Spatial.tsx 已删；Crypto 页 404 文案补"编译期决定"
- ✅ 文档纠偏：00-index 三节状态刷新（轻量项/断点四类/全绿）；02/03 头部过时断点标注修正
- ✅ pnpm build 零错误（阶段 4 收官轮已验）；✅ 嵌入形态人工走查清单（附录 B）——已执行（:129 走查记录，33 路由二轮，2026-08-22）

### 阶段 6：附录 B 走查轮（2026-08-22）——代码全绿，浏览器走查被环境阻塞

**走查前置修复（本轮提交，走查准备中实锚挖出的存量断链）**：
- `GET /api/audit` 收编 admin::audit 移出 datafusion-integration 门（21814227）
- **审计落表三处静默断链**（761927b3）：① builder 路径（open_path/open_memory）audit_manager 从不 attach_storage → 全部审计只打 debug 日志不落表（注释撒谎："传入 from_components attach storage"从未发生）；② executor 真实 entity_graph 未注册审计 schema → Select __audit_log 必 TableNotFound；③ B9 严格前缀校验堵死白名单 → "不可变表允许 Select"设计目标不可达
- 测试 fixture 修复（cb0dba82）：S23.1 匿名 DML fail-closed 后 protocol_audit_log 5 测试红（exec_as_admin 模式对齐 db_stress.rs）
- 验证：protocol_audit_log 12/12、plan26_snapshot 4/4（审计断言首次真实执行）、plan26_audit 3/3、dashboard_static 3/3、check/tsc 零错误

**走查执行：✅ 2026-08-22 完成（回环故障绕过：绑 LAN IP 192.168.4.102 + `--noproxy` curl）**，八项结果：

1. `/` Overview——走查抓到真 bug：后端 `/api/metrics` 返回 Prometheus 文本（P1 修复产物），前端 `request<T>` 按 JSON 信封解析 → "Unexpected token '#'"。修复：新增 `GET /api/metrics/json`（admin/system.rs handle_metrics_json）+ 前端 getMetrics 切换。代码已过 check/tsc/vite build；**运行时验证 ⬜ 被网络阻断**（重建二进制需重锁 Cargo.lock，同事新增 duckdb 可选依赖未入锁 + crates.io 走 127.0.0.1 代理已死，网络恢复后跑 curl + 浏览器复核）
2. `/config` ✅ 读改存全链：PUT flush_interval_ms 10→20 → `applied_fields:["bitcask.flush_interval_ms"]` + 回读 20 + 审计 `config_update`（字段级 old→new + prev_hash 链）+ `table=pks_config` 过滤参数生效
3. `/crypto` ✅：sm3/sm4/sm2 自检 200（hash_hex 32B / roundtrip_ok / verify_ok）+ `/api/crypto/env` 5 键全 bool + `PUT /api/crypto/sign` 409 正确拒绝（CryptoGuard 未随 `PKSDB_CRYPTO_GUARD=1` 启动时开关无宿主，B2 禁静默降级）+ bad JSON 400
4. `/storage-tier` ✅：四后端选项渲染 + 冷层统计降级显示 HTTP 404（object-store feature 门编译期决定，非 5xx 无白屏）
5. `/performance` ✅：flush_interval_ms 跨页回读 20（与 /config PUT 值一致）；ef_search/k1/b/max_entries 四读参数在位；WAL 热调卡片"未接入"（嵌入形态无 SharedWal，禁用态+说明符合 3.6 设计）
6. `/cluster` ✅：未启用态降级完整（pks.toml [cluster] 指引 + 空卡片 + 空表文案 + 三 tab）
7. `/audit-log` ✅：98 条记录渲染 + 表名过滤 + `POST /api/audit/verify` 链校验 `chain_intact:true, checked:107` + retention C 类说明文案
8. SPA 深链 ✅：`/settings` 直开刷新完整渲染不 404

遗留：第 1 项运行时验证（网络恢复后：TaskStop 服务 → cargo build → 重启 → curl /api/metrics/json + Overview 浏览器复核）。~~已于同日闭环~~：✅ 同事拉完 duckdb 依赖（Cargo.lock 入锁 + 缓存本地）后 `cargo build --offline` 成功 → 重启服务 → curl /api/metrics/json 200（DSQP 预热后 query_count=1/avg=16.1ms 活数据）→ 浏览器 Overview 指标卡片全部渲染无 "Unexpected token" → 4 页 404 降级文案生效（has404 && hasExplain 双真）。Plan 26 全部交付验证完毕。

**全页导航走查（33 路由，用户反馈驱动追加，2026-08-22 第二轮）**：附录 B 之外全部页面逐页 goto + 错误文案扫描——29 路由零错误；4 页抓出真问题（4a7d9fda 修复）：external-sources / data-integration / migration-tasks / migration-schedules 只显示生硬 "HTTP 404"。根因：所调 migration/foreign API 整组挂 `datafusion-integration` feature 门（http.rs 路由级 cfg），default 构建（当前嵌入形态）未编译——编译期决定，非运行时故障。修法：照 Crypto 页先例补 404 降级文案（"feature 编译期门控，需启用重新构建"），页面其余区块正常渲染。另 Overview "/" 复核确认 metrics bug 仍在（修复 41df967a 待二进制重建后生效）。

**DSQP 协议切换（用户反馈"好多 Invalid Request /dsqp"，2026-08-22 第三轮，6c651570）**：rmcp 收割（0af8ec5c）后 `/dsqp` 只收原生 DSQP JSON（顶层 operation），前端 dsqp.ts 仍发 JSON-RPC tools/call → db.* 全页面报 -32600。重写 dsqp.ts 到原生协议（query 智能路由 + actuate confirm 两段式 + list_tables→/api/info + memory 带 action）。验证：curl 端到端 + 浏览器五页（tables/browser/query/memory/vector）零 Invalid Request，/tables 列出 __audit_log。
### 阶段 5：快照/回滚/drift（轮 4 尾或独立）✅ 2026-08-22 完成
- ✅ 配置快照导出/导入（JSON）：GET/POST /api/config/snapshot（apply=false 预览 diff / apply=true 走 update_config 全链 + 审计 config-snapshot-import；格式版本只拒更新版）+ Config 页导出下载/两段式导入
- ✅ 变更历史列表：Config 页区块（auditLog(50,'pks_config')——审计线 record_config_change 已有，字段级 old→new 表格）；**GET /api/audit 已移出 datafusion-integration feature 门**（走查轮：handler 零 datafusion 依赖，属 cargo-cult 门控——审计可见性不应随查询引擎 feature 起伏）
- ✅ env vs TOML vs runtime drift：GET /api/config/drift 三层对比（PksConfig::load 拆 load_without_env 分离 toml/env 层）+ Config 页双栏面板；**f64 diff 走 ±1ULP 容差**（serde_json 非 arbitrary_precision 往返 1ULP 假差异，hnsw.level_mult 实证）
- 测试 4/4 绿（tests/plan26_snapshot.rs，独立目标）

## 5. 交付轮次

| 轮 | 内容 | 里程碑 |
|:---:|:---|:---|
| 1 | 阶段 0+1 | 无 404、dashboard 进二进制、增量 apply + 变更审计上线 |
| 2 | 阶段 2 | 假热切换清零（A 类生效+回读一致、B 类有管控、C 类有标注） |
| 3 | 阶段 3 | 生效可视化 + 8 个新域 |
| 4 | 阶段 4+5 | 轻量项 + 文档纠偏 + 快照回滚 |

## 6. 纪律红线

- mcp/http.rs 等同事 WIP 域：每次改动前双查（`git status --short` + `tasklist | grep rustc`），冲突面大则按降级路径调整顺序
- 一切 cargo 前置 `CARGO_BUILD_JOBS=4`；验证门 `cargo check --lib` 零错误；禁全量 `cargo test --lib`，分模块 + `--test-threads=2`
- 只 Edit 叠加，禁 reset/checkout/restore；不动别人 WIP 文件；每子项独立 commit

---

## 附录 B：前端人工走查清单（嵌入形态，每轮交付前过一遍）

1. `/` Overview 加载无 console error；`/api/info`、`/api/metrics` 200
2. `/config`：读-改-保存-重载全链路；B 类项出现二次确认；C 类项灰显+标注
3. `/crypto`：自检四端点 200；sign 开关切换（0.3 后）；env 面板只显示 bool（0.4 后）
4. `/storage-tier`：stats 加载（0.2 后）；连接测试成功/失败两分支
5. `/performance`：改 flush_interval_ms 后回读一致；batch_buffer_kb 显示"CAMAL 管理"
6. `/cluster`：拓扑加载；配置段保存（C 类标注生效后核对）
7. `/audit-log`：查询正常；enabled 开关（3.9 后）
8. 深链刷新（如 `/cluster` 直开）不 404 —— SPA fallback 路由验证（0.1 嵌入实现必须覆盖）
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-mcp/src/http_static.rs:1`
  - `crates/pks-mcp/build.rs:2`
  - `crates/pks-mcp/src/admin/export/formats.rs:3`
- **登记册 note**：代码实证：`dashboard/` 应用 + TesthubBaselines 页（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

