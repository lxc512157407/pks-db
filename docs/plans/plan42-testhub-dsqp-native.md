# Plan 42 — pks-testhub：DSQP 原生协议测试平台（夜巡数据底座 + 测试中心）

> 立项 2026-09-03。来源：plan41 §5.4 差距#6「测试编排平台化」+ §10.2「perf 基线不会自动攒」——两个问题的共同根因是**数据层真空**：夜巡 50+ 任务有执行雏形（benches/nightly_watch.ps1），但产物散落（md/json/log 异构）、无历史、无趋势、无告警。
> 终局参照：TiPocket 式统一测试平台（本仓单机版起步）。
>
> 状态：**v3 方案已拍板（2026-09-03）+ 上帝视角自审一轮完成 + P0.5 spike 完成（2026-09-04，§十四 9 项 0 红灯）**；P0 ✅、P1 ✅ 2026-09-04；P2 ✅ 2026-09-05（report CLI + 4 适配器 + PS1 接线，端到端 4/4 验收，落地差异见 §五/§七）；P3 ✅ 2026-09-05（基线回写 + failures 台账 + SF 口径守卫，分工裁定与毒数据教训见 §九）；P4 ✅ 2026-09-06（总览+趋势 2 页，DSQP v1.6 分页适配 + vite 代理验收，落地差异见 §八）；P5 ✅ 2026-09-06（3 个下钻页 + 冷备周演练首跑绿；引擎 .pksb 协议三缺口改判冷备，见 §八）。
> 铁律沿用 plan41：每条能力结论都有 file:line 证据，不信记忆信 grep；行号会漂移，接手后须重新锚定。

---

## 一、决策史与教训（三轮迭代，防止新会话回退到已否决方案）

| 版本 | 方案 | 结局 | 否决/纠正原因 |
|------|------|------|--------------|
| v1 | JSONL + Python 脚本 + 独立小服务 | ❌ 否决 | 用户拷问"自己的数据库自己的测试系统都不用吗？"——给数据库项目做测试平台不用自己的数据库，结构性缺陷 |
| v2 | pks-db 实例自存，但数据面全走 `/sql`（SQL 兼容层） | ❌ 否决 | 用户两次纠正：①"有用 dsqp 请求吗？"——SQL 面是兼容垫片（census 十二轮修的就是它的 preprocess 补丁），DSQP 才是原生协议；②"谁说的 dsqp 没有 ddl 建表自己仔细看"——"DSQP 无 DDL"是**错误断言**（枚举读到 180 行截断就下结论，尾部就有 Admin(create_table) 路由） |
| v3 | **DSQP 原生协议全链路**（admin 建表 / insert 写入 / select 查询 / upsert 基线） | ✅ 拍板 | 数据面 100% 原生协议，服务端一行代码不改；testhub 顺带成为 DSQP 协议 7×24 常驻 soak（census 管 SQL 面，testhub 管原生协议面） |

**教训沉淀（plan42 立项当天事故）**：下"缺能力"结论前必须读完枚举全量/grep 全量——DsqpOperation 枚举读到 180 行截断就断言"无 DDL"，实际 operation.rs:210-211 的 Admin 路由注释明确列着 create_table。

---

## 二、架构（三层，服务端零改动）

```
┌──────────────────────────────────────────────────────────────────┐
│ 展示层：Dashboard 测试中心（React19+Vite+ECharts，复用现有栈）   │
│   P4 两页：最新 run 总览 | 趋势页（基线±20%阴影带，仅展示）      │
│   取数走现有 dashboard/src/lib/dsqp.ts 的 dsqpPost               │
├──────────────────────────────────────────────────────────────────┤
│ 数据层：testhub 实例 = pks-db 独立进程（独立数据目录+端口+      │
│   固定二进制），4 张表存测试运行记录                             │
│   建表=DSQP admin create_table；写入=insert/bulk_insert；        │
│   查询=select+filters；基线更新=upsert（filters+data 双带）      │
├──────────────────────────────────────────────────────────────────┤
│ 执行层：nightly_watch.ps1 骨架不动，任务定义外置 tasks.json，    │
│   每任务执行后调 report CLI（Rust）→ POST /dsqp 写入             │
│   PS1 Transcript（watch_session.log）仍是原始事实源兜底          │
└──────────────────────────────────────────────────────────────────┘
```

关键点：testhub 实例与被测库**同进程不同实例**——平台可用性不依赖被测系统（被测库挂了恰恰最需要看测试历史）；实例用**固定二进制**（不随 HEAD 重建，防夜巡构建破坏引擎→平台失明级联）。

---

## 三、DSQP 操作面证据锚点（2026-09-03 全部重新核验）

| 能力 | 锚点 | 说明 |
|------|------|------|
| DDL create_table | `crates/pks-executor/src/admin.rs:82`（CREATE_TABLE 常量）、`:119-159`（dispatch_admin_action）、`:163-235`（execute_create_table） | 参数=table_name + fields[{name, field_type, primary_key?, nullable?, indexed?...}]（字段属性可选，admin.rs:217-233），**显式列型建表** |
| 列型（已核验 6 种） | `crates/pks-executor/src/admin.rs:198-206` | i64/f64/string/bool/bytes/**json**；timestamp 建表被拒（FieldType 有但解析不收，§十四#3） |
| admin 双闸门 | `crates/pks-executor/src/admin.rs:115-116`（闸门实现 `:654-665`） | `admin_enabled == true` 且 `principal.is_super_admin()`——全局 API Key ≡ super_admin（§十四#1 ✅ 核验通过）；**admin_enabled 默认 false**（pks-config/src/lib.rs:210），testhub 实例 pks.toml 须显式开 |
| DML 全家 | `crates/pks-common/src/protocol_types/operation.rs:96-111` | Select(96)/Insert(97)/Upsert(98)/Update(99)/Delete(100)/BulkInsert(108)/BulkUpsert(110)/Aggregate(111) |
| bulk_insert W8 | `crates/pks-common/src/protocol_types/operation.rs:103-110` | 批量优化路径（单次 WAL fsync），metrics 批量写入用它；单批 ≤10000 行（insert.rs:45-52） |
| 其他 DDL | `crates/pks-common/src/protocol_types/operation.rs:200-205`（CreateView/DropView/QueryView、DropTable:205）；ColumnarCreate:167；Backup/Restore:188-189 | schema 迁移与备份演练的原料 |
| HTTP 端点 | `crates/pks-mcp/src/http_dsqp.rs:19`（handle_dsqp_post）、`:103-113`（单条/批量分流） | POST /dsqp：单条=原生 body 直调 call_dsqp；批量=JSON 数组逐条执行；MCP 信封（method 字段）被 -32600 指引去 /mcp |
| 鉴权 | `crates/pks-mcp/src/http.rs:179-188` | `PKS_SERVER_API_KEY`（回环也强制）；`PKS_SERVER_ALLOW_INSECURE=1` 仅本机调试 |
| 实例启动 | `src/main.rs:62`（PKS_DATA_DIR 回退）、`:220/307`（serve_http） | `--server <addr>` + `--data-dir <path>` 或 PKS_DATA_DIR |
| Upsert 铁律 | 嵌入式持久化轮实测坑 | **filters+data 必须双带**，缺一即错 |
| dashboard 现成客户端 | `dashboard/src/lib/dsqp.ts` | dsqpPost 封装 + actuate list_tables 使用先例，测试中心页零新增服务端 API |
| 夜巡脚本 | `benches/nightly_watch.ps1` → `benches/reports/` | 产物：tpch_report.md / execution_report.json / mutants.json / watch_session.log |

---

## 四、DSQP 缺口回流清单（上帝视角自审新增——testhub 是 DSQP 第一个真实用户，痛点必须回流）

平台设计中的每一处"绕行"都是 DSQP 的能力缺口信号，逐条登记为 backlog 候选，不许静默绕过：

| # | 绕行点 | 现状绕法 | 缺口信号（backlog 候选） |
|---|--------|---------|------------------------|
| G1 | median/percentile 须 Rust 侧算 | select 拉 7 天窗口 → CLI 里算中位数 → upsert 回 baselines | 分析型数据库表达不了"7 天窗口中位数"——**最响的警报**，候选：percentile/median 聚合 |
| G2 | 无 UNIQUE 约束 | baselines 靠 upsert（filters+data）幂等更新 | 候选：DDL 唯一键约束 |
| G3 | create_table 拒收 timestamp 列型（FieldType 枚举有 Timestamp——field.rs:19，但 admin.rs 建表解析只认 6 型，§十四#3）+ $gte/$lte 只收 f64、ISO 字符串不可比较（filter.rs:17-20，§十四#2） | 时间列一律 i64 毫秒时间戳 `*_ts`，前端格式化展示 | 候选：① create_table 放开 timestamp/date 列型 ② 字符串比较算子（$gte_str 等） |

规则：每次新绕行必须回填本表；本表定期（月度）回流 DSQP 主 backlog 评审。

---

## 五、schema（4 张表；列型 6 种已核验；时间列= **i64 毫秒时间戳 `*_ts`**——$gte/$lte 只收 f64、ISO 字符串不可比较，§十四#2/#3）

```
test_runs:     run_id(string, primary_key) task_name(string) started_ts(i64) finished_ts(i64)
               status(string: running|success|failed|partial) git_rev(string)
               schema_version(i64，迁移预留) total(i64) passed(i64) failed(i64)
               duration_ms(i64) machine_tag(string) summary(string) artifact_path(string)
task_metrics:  run_id(string) task_name(string，冗余列——7 天窗口查询免 join) case_name(string)
               metric_name(string) metric_value(f64) recorded_ts(i64)
baselines:     task_name(string) metric_name(string) median_value(f64) sample_count(i64)
               window_start_ts(i64) window_end_ts(i64) source_run_ids(string，JSON数组序列化)
failures:      run_id(string) case_name(string) kind(string: parse|exec|assert|timeout|other) detail(string)
```

口径说明：
- **transcript 不入库**——27 个 fuzz target 每晚体量不小，只入摘要指标 + artifact_path 文件指针，防 testhub 实例膨胀
- 无 UNIQUE 约束（文档范式）：baselines 用 upsert 幂等（G2 已登记）；~~test_runs 声明 run_id 为 primary_key——data 带主键值时存储层同 key 自然覆盖~~（**P2 实测修订 2026-09-05**：actuate 建表路径 primary_key 属性未生效——schemas/*.json 全部 `primary_key:false` 含 run_id/_pks_uid，同 (run_id,task_name) 重复 insert 追加成新行不覆盖。**幂等唯一可靠路径 = CLI 侧 delete-before-insert**，已实装并两连跑验证计数不涨）
- metrics 长表（case_name × metric_name）天然适配异构任务：tpch 的 Q1-Q22 median_ms、mutants 的 killed/survived、fuzz 的 cov/corpus/crashes、llm 的 ok/fail/fragile 全走同一张表
- 端口与地址（**2026-09-04 P1 实测修订**）：testhub 实例 `192.168.4.102:3947`——本机 loopback（127.0.0.1/127.0.0.2/172.28.112.1）被环境级黑洞（任何监听器含 python 对照均连不上），唯一通路 LAN-IP；且 pks-db.exe 有两条历史防火墙 Block 规则（TCP/UDP Query User）需禁用（已禁）。数据目录 `F:/datachain/testhub-data`
- **建表/删表通道（P1 实测钉死）**：server 二进制的 admin 通道是死路——`open_path`→builder 的 `load_pks_toml_if_needed`（builder.rs:852-887）只应用 plugins/storage/audit/security/cluster 五段，**不读 admin_enabled**；建表必须走 **`{operation:"actuate", action:"create_table", table:..., fields:[...]}`**（tools.rs:151-163→call_create_table，无 admin_enabled 闸门，但列型只认 5 型无 json——source_run_ids 用 string 存 JSON 序列化不受影响）。actuate 同为 DSQP 原生 9 操作之一，不破"原生协议全链路"原则
- **bulk_insert 绕行（P1 实测）**：/dsqp v2 路由面（tools.rs call_dsqp 白名单）无 bulk_insert——批量写入用 `{operation:"insert", data:[...数组]}`（insert.rs:37 data_array 原生批量，单次提交等价 W8）
- **upsert 键列必须双带进 data（P1 实测）**：filters 匹配 + data 更新两分支都依赖 data 含键列（task_name/metric_name）；缺键列时 insert 分支行无键值、select by key 查不到。§六样例 #5 的形态正确
- 行自动盖 `_pks_owner` 章（API key 持有者），无害；~~insert 带 pk 值时同 key 覆盖（重试幂等）实测成立~~（**同上被 P2 实测推翻**：非主键表 insert 恒追加；见上一条修订）
- **API key 落盘（P2 教训 2026-09-05）**：P1 启动实例时 key 只注入了进程环境，跨会话即丢（本机/User/Machine 环境变量、启动脚本、WAL 指纹全查无果，只能换 key 重启）。现 key 落盘两处：`F:/datachain/testhub-data/api_key.txt`（Invoke-Report 每次读取）+ `benches/testhub_start.ps1`（启动脚本，含固定二进制路径）。单机测试实例明文可接受（不接外部 SaaS）

---

## 六、DSQP 请求样例（2026-09-04 spike 钉死：信封=request.rs:19-198 的 DsqpRequest 对象；**filters 一律 Mongo 风格对象，不是数组**——request.rs:23 `HashMap<String,Value>`）

```jsonc
// 1. 建表（admin 动作；实例 pks.toml 须 admin_enabled=true）
{ "operation": "admin", "action": "create_table",
  "table_name": "test_runs",
  "fields": [
    {"name": "run_id", "field_type": "string", "primary_key": true},
    {"name": "task_name", "field_type": "string"},
    {"name": "started_ts", "field_type": "i64"}, {"name": "finished_ts", "field_type": "i64"},
    {"name": "status", "field_type": "string"}, {"name": "schema_version", "field_type": "i64"},
    {"name": "duration_ms", "field_type": "i64"}, {"name": "summary", "field_type": "string"}
  ] }

// 2. 单条写入（data 带主键 run_id → 存储层同 key 覆盖，重试幂等）
{ "operation": "insert", "table": "test_runs",
  "data": [{ "run_id": "2026-09-04T19:00-nightly", "task_name": "tpch_sf05",
             "started_ts": 1757000400000, "finished_ts": 1757003250000,
             "status": "success", "schema_version": 1, "duration_ms": 2850000,
             "summary": "22/22 pass" }] }

// 3. 批量写入 metrics（W8 路径；单批 ≤10000 行，构建期失败整体拒绝）
{ "operation": "bulk_insert", "table": "task_metrics",
  "data": [
    {"run_id": "2026-09-04T19:00-nightly", "task_name": "tpch_sf05", "case_name": "Q1", "metric_name": "median_ms", "metric_value": 123.4, "recorded_ts": 1757003250000},
    {"run_id": "2026-09-04T19:00-nightly", "task_name": "tpch_sf05", "case_name": "Q2", "metric_name": "median_ms", "metric_value": 56.7, "recorded_ts": 1757003250000}
  ] }

// 4. 查询（7 天窗口：i64 毫秒时间戳走 $gte；dashboard 侧 operation 用 "query" 同义——FromStr 别名）
{ "operation": "select", "table": "task_metrics",
  "filters": { "task_name": "tpch_sf05", "recorded_ts": { "$gte": 1756395600000 } },
  "order_by": [{ "field": "recorded_ts", "direction": "asc" }] }

// 5. 基线更新（filters+data 双带铁律：复合键 (task_name,metric_name) 非单列主键，upsert 主键回填帮不上——insert.rs:374-384）
{ "operation": "upsert", "table": "baselines",
  "filters": { "task_name": "tpch_sf05", "metric_name": "Q1_median_ms" },
  "data": [{ "median_value": 120.1, "sample_count": 6,
             "window_start_ts": 1756395600000, "window_end_ts": 1757000400000,
             "source_run_ids": "[\"r1\",\"r2\"]" }] }
```

---

## 七、report CLI（Rust，执行层钩子）

```
testhub-report --run-id 2026-09-03T19:00-nightly \
               [--artifact tpch=benches/reports/tpch_report.md] \
               [--artifact census=target/execution_report.json] \
               [--artifact mutants=mutants.out/mutants.json] \
               [--artifact fuzz=benches/reports/watch_session.log] \
               [--endpoint http://127.0.0.1:3947/dsqp] [--api-key-env PKS_SERVER_API_KEY]
```

- 4 个适配器（regex/serde_json 解析，**不动 harness 本体**——平台是旁路观察者，只归一化输出）：
  - tpch → Q1-Q22 median_ms/rows
  - census/llm → generated/executed_ok/executed_fail/fragile_count
  - mutants → total/killed/missed/survived/score
  - fuzz → 每 target 的 cov/corpus/crashes（摘要入库，transcript 留指针）
- 鉴权 Bearer PKS_SERVER_API_KEY
- **网络失败只 WARN 不阻断夜巡**（exit 0）——transcript 是原始事实源，事后按 §十二 backfill 补灌

**P2 落地差异（2026-09-05 实采，与初稿的出入）**：
- 默认端点 `http://192.168.4.102:3947/dsqp`（非 127.0.0.1——loopback 环境级黑洞）；reqwest blocking + `no_proxy()`（clash 死代理黑洞 LAN-IP 前科）
- census 产物真实路径 `target/llm-sql-gen/execution_report.json`；mutants 用 `mutants.out/outcomes.json`（顶层键 total_mutants/missed/caught/timeout/unviable/success，**无 killed/survived 键**——映射 caught→killed、missed→survived，score=caught/(caught+missed)）
- fuzz transcript **无 cov/corpus 行**——降级为每 target runs/crash_runs/duration_ms（`=== <label> start/done: HH:MM:SS` + `[<label>] exit code: N`，同 label 多轮累计）；cov 落盘后再扩适配器
- 解析纯字符串 + serde_json（未引入 regex，零新增依赖）；行前缀 + split('|') 足够
- 接线现状：tpch/llm 走 task.report、fuzz 走组级 report_after；**mutants 暂无夜巡任务位**（mutants.out 产物来自手工跑）——入清单后加 report 字段即接上

---

## 八、Dashboard 测试中心（P4 只做 2 页，其余 3 页 P5 可选）

| 页 | 内容 | 取数 |
|----|------|------|
| 最新 run 总览 | 各任务状态/时长/摘要卡片 + 失败红点 | dsqpPost select test_runs |
| 趋势页 | TPC-H 22 查询时间线 + 基线±20% 阴影带 + 超标红点 | select task_metrics + baselines |

- 技术栈完全复用 dashboard（React19+Vite+ECharts+Tailwind），EChart.tsx 封装直接复用
- **阴影带仅展示，不做第二重判定**（±20% 判定只有 perf 门一个，防双重阈值叠加误报）
- 可选 3 页（P5）：run 详情下钻 / 基线管理 / 失败台账

**P4 落地差异（2026-09-06 实施钉死）**：
- 2 页落位：`/testhub`（TesthubOverview：每任务最近 run 卡片 + 通过率 + 失败台账倒排 30 条）+ `/testhub/trends`（TesthubTrends：22 查询选择器 + median_ms 时间线 + 基线虚线 + ±20% 阴影带（stack 两层拼带）+ 超 +20% 红点 + 22 查询总览表）；侧栏新增「测试中心」组
- **DSQP v1.6 分页适配**：pinned 二进制已移除 legacy limit/offset（-32000 拒收实测）——新增 `dsqpSelectAll` 助手（page/page_size 翻页取全量，上限 5000 行）；`db.select` 旧签名保留给存量页不动
- **验收路径 = vite dev 代理**：http_static.rs 是编译时 `include_bytes!` 嵌入 dist，内嵌新页须重建二进制——违反 §二固定二进制纪律；正式验收走 `PKS_API_TARGET=http://192.168.4.102:3947 npx vite --host 192.168.4.102 --port 5174`，四路全绿（页面 HTML / test_runs 5 行 / baselines 22 行 / task_metrics 88 行×22 case）。下次正常发版重建时自然内嵌
- **本机回环黑洞坑（P2 踩过再犯）**：clash TUN 劫持 127.0.0.1/::1——netstat 显示 LISTENING 但 SYN 超时（curl/node fetch 全灭，`--noproxy` 无效）→ vite 一律绑 LAN IP 192.168.4.102（与 testhub 实例同路径，已实证畅通）
- CORS 顺带绕开：未配 `PKS_SERVER_ALLOWED_ORIGINS` 时服务端只回显 localhost origin，LAN IP 直连跨域会被拦——vite 代理同源方案天然规避（浏览器只见 5174 同源）
- baselines 键形如 `Q1_median_ms`（Q 号 + `_median_ms` 后缀），趋势页按此后缀解包；failures 无时间列，按 run_id（内嵌 ISO 日期前缀）字符串倒排近似时间倒排

**P5 落地差异（2026-09-06 实施钉死）**：
- 3 页落位：`/testhub/run/:id`（TesthubRunDetail：run 元信息 6 卡 + 指标明细表（case 折叠）+ 失败明细全文）、`/testhub/baselines`（TesthubBaselines：**只读**基线管理——防手改绕过 CLI 的 min-samples 下限）、`/testhub/failures`（TesthubFailures：kind/任务/关键词三维过滤 + run 下钻链接）；总览页 run_id 卡片改链接入口，侧栏测试中心组补至 4 入口。列名坑：task_metrics 值列实测为 `metric_value`（无 value/unit 列——RunDetail 初版凭想象写错，代理验收 KeyError 抓获后修正重构建）
- **§十二.3 周备改判冷备（引擎 .pksb 协议三缺口，实测+源码三重锁死）**：① `operation:"backup"` 走 build_request_legacy 丢 meta.why → 意图闸门恒拒 META_WHY_REQUIRED（tools.rs legacy 分支不提取 meta，v1.6 S6 收口只补了 v2 面）；② actuate→admin 通道需 admin_enabled=true，但 run_server_mode 永不读 data_dir/pks.toml（只有 --compute-node 分支读）→ server 模式 admin 恒关；③ backup_path 校验禁绝对路径/驱动器前缀（PROTO-002，attack_vector_tests.rs）→「备份到另一盘」协议层即不可达。**裁定**：周备走 `benches/testhub_backup.sh`（停→冷拷 pax.wal/schemas/auto_id 至 G:→分离式重启→鉴权查询验证→保留 8 份轮转），版本无关立即可用；引擎 .pksb 链 dogfood 由 plan41 S3 restore_drill_tests 夜巡承担，不欠账。三缺口修复（legacy 补 meta 提取 / server 模式读 toml / backup_path 语义）留待引擎发版
- 首演练实证（两跑）：G: 落盘两份快照，终态 weekly-20260904-0821（376K：pax.wal + schemas + auto_id + api_key + pks.toml），实例重启后 4 表数据完整（5/175/22/3 行）。**第二坑（首跑后抓获）**：Git Bash `nohup ... &` 在 PTY 托管环境下不是真分离——实例随脚本进程树退出被连带杀（脚本报 OK 后 2 分钟实例已死）→ 改 PowerShell `Start-Process`（独立隐藏控制台，脱离 bash 树），90s 复核实例仍活 + 鉴权查询 success，真分离实证
- **start.ps1 编码地雷（本日实故）**：UTF-8 无 BOM 中文注释被 powershell.exe 按 GBK 误读 → `$env:PKS_SERVER_API_KEY` 行静默解析失败 → 实例死于缺 key——已改 ASCII-only 并注明教训；实例生命周期统一走 bash

---

## 九、基线自动回写（解 plan41 §10.2「check 脚本只读不写，7 天基线不会自动攒」）

- 触发：夜巡 tpch 任务完成后，report CLI 自动执行
- 逻辑：select 7 天窗口 → **Rust 侧算中位数**（G1 已登记缺口）→ upsert 进 baselines → 同步生成 tpch_sf05_baseline.json 兼容副本（保住现有 check-tpch-perf-regression.py 的读取口径）
- 样本阈值：**与 plan41 §10.2 的 7 天窗口对齐**，样本数=窗口内夜巡自然产出数（≈7），下限 5——低于 5 不回写（早期数据不稳定）
- ±20% 与 perf 门**同源同口径**（plan41 §2.2 V4 定标），不在平台内另设阈值

**P3 落地差异（2026-09-05 实施时钉死）**：
- **双基线分工裁定**：同日 plan41 #9 会话把 check-tpch-perf-regression.py 升级为 V5 棘轮（history FIFO≤14 + 四守卫：红不回写/整体迟滞>5%拒写/新鲜度12h/原子写，自带 `--update-baseline`）。为不双写打架：**json 文件归 V5 独占回写**；Rust CLI `--update-baseline` 只维护 DSQP baselines 表（P4 趋势页数据源），json 副本**仅在文件缺席时播种 v1 格式**（V5 load_baseline 会用旧 median_ms 自动播种 history），存在即不碰——否则一次覆写清空 V5 全部 history
- 接线：nightly_watch.ps1 Invoke-Report 在 tpch 任务 exit 0 时自动追加 `--update-baseline`（样本下限 5=CLI 缺省，backfill 可 `--min-samples 1`）
- 窗口过滤实测：recorded_ts >= now-7d（8/27 出窗 / 8/30 入窗，双验证正确）
- **SF=3 毒数据事故（P3d 抓获）**：P2 管道曾把 2026-09-01 的 SF=3 共享争写 md 产物入库成 22 条毒 metrics + 毒基线（Q1=1755.5 实为 SF=3 口径）——plan41 V4 防线只挡 check 脚本、不挡上报适配器。已清毒（DB 三表 tpch 行 + 毒基线全删）+ **adapt_tpch 加 SF=0.5 头守卫**（与 check 脚本 parse_input 同串同源，非 SF=0.5 头拒收且走 failures 台账 kind=parse，不静默）
- check e2e 双向验证：同源轮全绿 exit 0；异轮 4 查询红 exit 1（灵敏度实证，非摆设门）
- 已知事项：check 脚本 ✅/❌ 在 GBK 控制台可能 UnicodeEncodeError（属 V5 文件，未动，调用侧用 PYTHONIOENCODING=utf-8 兜底）

---

## 十、分期实施（P0→P5，人日区间 5~8；口径：初估 4.5 人日 × 历史 GUI 五轮膨胀系数 1.1~1.8）

| 阶段 | 内容 | 预估 | 验收 | 状态 |
|------|------|------|------|------|
| P0 | tasks.json 外置 nightly_watch.ps1 任务清单 + **P0.5 spike：§十四 9 项一次问清** | 0.5~1d | PS1 读表驱动跑通现有全部任务，行为不变；9 项核验结论回填本文档 | **P0.5 ✅ 2026-09-04（0 红灯）**；tasks.json 进行中 |
| P1 | testhub 实例启动 + DSQP 建表（4 表）+ 写入通路打通 | 1d | 手工 insert/select 走通 | **✅ 2026-09-04**（4 表建成；insert 批量/时间窗 select/upsert 幂等/delete 实测全过；actuate 通道与网络坑见 §五） |
| P2 | report CLI + 4 适配器 + PS1 接线 | 1.5~2d | 夜巡后 select test_runs 见当日记录 | **✅ 2026-09-05**（`src/bin/testhub_report.rs` 545 行：4 适配器 + delete-before-insert 幂等 + WARN 不阻断；单测 3/3；端到端真实产物 4/4 上报，129 metrics/3 failures，两连跑零重复；tasks.json report/report_after 字段 + PS1 Invoke-Report 钩子接线。落地差异与幂等修订见 §五/§七） |
| P3 | 基线自动回写 + failures 台账 | 0.5~1d | baselines 自动更新；失败任务落表 | **✅ 2026-09-05**（CLI `--update-baseline`：7d 窗口→Rust 中位数→upsert，json 副本仅缺席播种（V5 棘轮分工）；`--task-failed` 三路失败落表（命令非零退出/产物缺失/适配失败）+ SKIPPED 防陈旧冒名；SF=0.5 口径守卫堵 SF=3 毒数据（P3d 抓获已清）。单测 5/5，check e2e 双向绿+红） |
| P4 | Dashboard 2 页 | 1~2d | 浏览器可见总览+趋势 | **✅ 2026-09-06**（TesthubOverview + TesthubTrends + dsqpSelectAll v1.6 分页助手 + 路由/侧栏接线；构建 exit 0（3539 模块）；vite 代理四路验收全绿。正式内嵌待下次发版重建二进制，落地差异见 §八） |
| P5（可选） | 3 个下钻页 + Backup 定期演练 | +1d | 按需启动 | **✅ 2026-09-06**（run 详情/基线管理/失败台账 3 页 + `testhub_backup.sh` 冷备周演练首跑绿：G: 盘 376K 快照 + 实例停-拷-起-验全自动；引擎 .pksb 协议三缺口（legacy 丢 meta / server 模式不读 toml / backup_path 禁绝对路径）改判冷备，缺口登记待发版修。落地差异见 §八） |

---

## 十一、止损线 / 系统级验收（上帝视角自审新增）

- **成功线**：连续 7 夜数据完整入库 + 基线回写触发 ≥1 次 + Dashboard 两页可用
  - **现状（2026-09-06）**：三项中两项已达标——Dashboard 两页 ✅（P4/P5 共 5 页）、基线回写 ✅（P3d 实测 22 条 upsert）；「7 夜连续入库」**未启动**：夜巡全链（tasks.json→跑任务→上报→回写）至今只做过分环节模拟，从未真实过夜（watch_session.log 最后 mtime 早于 P2 接线日）。判定工具已就绪：`benches/check-success-line.sh`（夜窗口 18:00~06:00 连续性 + census/mutants/fuzz 三任务入库完整性；判定逻辑已用历史数据自测——正确识别当前 PARTIAL，5 条 run 全在人工时段）。**夜巡启动经用户裁定暂缓**（夜间长跑占编译资源，待窗口合适再启；启动后 7 夜可验收）
- **止损线**：P0.5 spike 发现 DSQP 缺口阻塞项 >2（9 项核验中红灯超两个），或实际人日超区间上限 8——立即停下回到用户重拍范围，不带病硬闯
- 每阶段完成回填 §十 状态列（本文件是唯一事实源，同 plan41 验收条款 1）

---

## 十二、运维三件套（上帝视角自审新增）

1. **backfill 路径**：testhub 实例宕机期间 transcript 照常落盘 → 恢复后 report CLI `--replay <transcript>` 补灌断档期——实例宕一周基线不断档
2. **schema 迁移策略**：test_runs.schema_version 字段预留；变更=新建表迁移+旧表归档（DropTable/CreateView 原料已在 §三），不做原地 alter（是否支持加列→§十四 待核验）
3. **testhub 自身持久化用自家 Backup/Restore**：每周 Backup 拷出另一磁盘（顺带 dogfood 备份链 + 缓解单机单点）——最现成的 dogfood 机会，不许再漏

---

## 十三、风险防线

| 风险 | 防线 |
|------|------|
| 夜巡构建破坏引擎→平台失明 | testhub 实例**固定二进制**，不随 HEAD 重建 |
| 引擎 bug 丢测试记录 | transcript 永远是原始事实源，testhub DB 只是可查询投影（双写兜底） |
| 平台侵入测试本体 | 适配器只归一化输出，不动 harness（「源码问题修源码」同源原则） |
| 单机单点 | §十二.3 每周 Backup 拷出另一盘 |
| 附加收益声明 | testhub=DSQP 协议 7×24 常驻 soak（写/读/聚合/幂等每晚真实流量）——census 管 SQL 面，testhub 管原生协议面，互补不互替 |

---

## 十四、P0.5 待核验清单（9 项，2026-09-04 spike 完成，全部有结论——0 红灯，未触止损线）

| # | 项 | 结论（file:line 证据） |
|---|----|------|
| 1 | API key 鉴权路径 principal 是否 super_admin | ✅ 通。全局 Key ≡ super_admin（`crates/pks-mcp/src/http_dsqp.rs:40` 注释、`http.rs:486-488` 显式 `Principal::super_admin()`），过 admin.rs 双闸门 |
| 2 | select filters 时间范围算子（gte/lte） | ⚠️ **$gte/$lte 只收 f64 数值**（`crates/pks-common/src/protocol_types/filter.rs:17-20` Gt/Gte/Lt/Lte(f64)）——ISO 8601 字符串不可比较。**对策：时间列一律 i64 毫秒时间戳（`*_ts`），前端格式化展示** |
| 3 | json/timestamp 列型 | FieldType 枚举有 Timestamp/Date/Decimal/Enum/Array/Struct/Uuid/Serial（`crates/pks-common/src/entity/field.rs:6-59`），但 **create_table 解析只认 6 型**：i64/f64/string/bool/bytes/**json**（`crates/pks-executor/src/admin.rs:198-206`）。json 可用、timestamp 建表被拒——schema 维持 §五 5 型 + json 不需要 |
| 4 | filters 表达力：OR / IN / LIKE / ORDER BY / LIMIT | ✅ 全支持：Or/And/Nor/Not/In/Nin/Like/NotLike/Contains/Regex（filter.rs:21-41）；order_by=[{field,direction}]（types.rs:31-35）；pagination={limit,offset}（types.rs:11-15，缺省 max_limit=10000，state.rs:310）。**⚠️ filters 是 Mongo 风格对象（`HashMap<String,Value>`，request.rs:23），非数组——§六样例已修正** |
| 5 | bulk_insert 原子性 | ✅ 构建期任一行失败即整体 Err 不落盘、写入单次提交（insert.rs:26-110）；单批上限 10000 行（insert.rs:45-52，spec §10.3.4） |
| 6 | 并发写语义 | ✅ 表级写锁串行化（insert.rs:27 acquire_write_lock；upsert 入口同锁 insert.rs:371）；CLI 写 + dashboard 读并发安全 |
| 7 | 加列 / alter 支持 | ❌ 无 add_column/alter_table（grep 全仓无命中）。**schema 迁移确认走 §十二.2 新建表+旧表归档原案** |
| 8 | aggregate 能力边界 | AggregateSpec={aggregates:[{function:count/count_distinct/sum/avg/max/min,field,alias}],group_by,having}（types.rs:69-97）。**无 median/percentile → G1 缺口确认**，中位数仍 Rust 侧算 |
| 9 | CreateView 可用性 | DsqpOperation::CreateView 存在（operation.rs:200，dispatch.rs:34）。趋势页数据量小（7d×22q≈154 行）无需视图加速，P4 不依赖 |

**Spike 附带关键发现（均已回填本文档）**：
- **#10（2026-09-04 e2e 补充）aggregate 直发形态被 legacy 路由丢 spec**：`{"operation":"aggregate","aggregate":{...}}` 报 `Aggregate requires aggregate spec`——v2 白名单只认 9 个高层操作，`aggregate` 落入 `build_request_legacy`（tools_transact.rs:196）不提取 spec；**正确形态 `{"operation":"query","aggregate":{...}}`**（tools_route.rs:76-78 自动路由）。validate.rs 错误文案已加指引；CLI/dashboard 现行代码均用 query 形态无实际故障
- `admin_enabled` 默认 **false**（`crates/pks-config/src/lib.rs:210`）——testhub 实例 pks.toml 必须显式 `admin_enabled = true`，否则 admin 全动作被拒（admin.rs:659 OPERATION_NOT_SUPPORTED）
- upsert 已支持 spec §2.1 形态：filters 空时从 EntityDef 主键+data 回填点查条件（insert.rs:374-384）；但 baselines 唯一键是 (task_name,metric_name) 复合、单列主键表达不了 → **filters+data 双带铁律维持**
- insert 若 data 带主键值则存储层自然覆盖去重（insert.rs:94-99）——test_runs 声明 run_id 主键可获**重试幂等**
- /dsqp 单条/批量双形态（http_dsqp.rs:103-113）；body 上限 32MB；PKS_SERVER_API_KEY 回环也强制（http.rs:178-188）

---

## 十五、新会话接手指引

1. 读完本文档全文（自包含，无外部依赖）
2. 动文件前双查：`git status --short`（脏=有人）+ `tasklist | findstr cargo rustc`（编译中不动编译图内源码）
3. 重锚 §三 行号（行号会漂移，符号名 grep：execute_create_table / DsqpOperation / PKS_SERVER_API_KEY）
4. 从 **P0 起步**：benches/nightly_watch.ps1 任务清单外置 tasks.json + P0.5 spike 核验 §十四 9 项
5. 关联文档：plan41（测试方法谱系台账，§10.2 是本计划基线回写的对口问题）
6. cargo 纪律：CARGO_BUILD_JOBS=4，不跑全量测试；pks-db 是专利筹备私密项目，testhub 全本地，不接外部 SaaS
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `benches/testhub_start.ps1:7`
  - `benches/testhub_backup.sh:16`
  - `dashboard/src/pages/TesthubBaselines.tsx:35`
- **登记册 note**：代码实证：`dashboard/src/pages/TesthubBaselines.tsx`+`benches/testhub_*`（agent 代码交叉验证核准）；plan42 同号双子文档
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

