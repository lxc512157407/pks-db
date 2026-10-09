# 三生态 wire 协议面对拍：连接器正确性 + 与真实库性能对比（2026-10-07）

> **修订 v3（同日 F8/F9 落地轮）**：F8 尾款（pgwire SELECT 快路径接线）+ F9
> （ephemeral 读锁读写分离）实施后三线同参重测。v2 数据保留在 §二（标题带 v2），
> 本节为新终账。任务与口径定义见文首——MySQL/PG/Redis 全部官方真实客户端 +
> 真实参照库（WSL Ubuntu-22.04）。
>
> ⚠️ **网络口径总注记**：PKS 三服务跑在 Windows 宿主（`0.0.0.0`，release 构建 v3），
> 客户端与真实参照库在 WSL 内。WSL→PKS 每连接过 WSL2 NAT；RTT 实测 p50=0.089ms
> （loopback 0.068ms），网络税可忽略。

## 〇、v3 终账（F8/F9 修复后的三线重测，同工具/同参数/同数据规模）

### 本轮代码改动（HEAD 工作树，F8/F9）

- **F8 尾款**：`pks-pgwire` SELECT 快路径接线（镜像 mywire 903cbd25）——
  `plan_and_execute_routed`：简单 SELECT 先走 per-connection `PksSqlRouter::execute`
  双路判定（DSQP 直译直出 / DF 非空 batches 直出），`*`/表达式/空结果/Multi/错误
  回落 `sql_dataframe` 原路。simple + extended 两个查询面共用 `route_and_execute`
  同时生效。单测 72/72 绿（含新增 simple_projection_names/json_to_text 2 项）。
- **F9**：`pks-bitcask` journal `writer` 锁 Mutex→RwLock 读写分离 + ephemeral
  模式 append/append_batch 直写（绕过 batch_buf，写入即对读者可见）+ 读者
  （read_at/read_zero_copy）降为 read guard 并行切片。分模块测试 286 绿
  （ephemeral 13 + journal 90 + vlog 54 + recovery 26 + engine 86 + txn_journal 17）；
  期间抓到并修复 append_batch 漏改（batch_buf 数据对读者不可见 → vlog 分离读越界）。

### 三线终账 v3

| 线 | 指标 | PKS v3 | 真实参照（同参同窗口） | 比值 | v2 基线 |
|:--|:--|---:|---:|---:|---:|
| PG | pgbench TPS（4c×50t，字面量脚本） | **958.6** | PostgreSQL 930.2 | **1.03x 反超** | 122.6（0.08x） |
| PG | 点查 SELECT p50（psql timing） | **1.3-1.9ms** | 0.16ms | — | 12.8ms |
| PG | UPDATE 点写 p50 | **0.3-0.6ms** | 1.5-1.8ms | 反超 | 7.2ms |
| MySQL | mysqlslap 平均/轮（4 并发×3 迭代×200 查询） | **0.042s** | durable 0.230s / 组提交 0.135s | **3.2x / 5.5x** | 0.089s（组提交口径 1.45x） |
| Redis | SET 无流水线（20c×10K） | 70.4K | 227K | 0.31x | 62.5K（0.28x） |
| Redis | GET 无流水线 | 81.3K | 244K | 0.33x | 64.0K（0.26x） |
| Redis | SET 流水线 -P 16 | 914.9K | 2.44M | 0.38x | 1.04M（0.43x） |
| Redis | GET 流水线 -P 16 | 1116.4K | 2.78M | 0.40x | 918K（0.33x） |
| Redis | PING 流水线 -P 16 | 1258.0K | 3.45M | 0.36x | 1235K（0.36x） |

**归因**：
- **PG 线 7.8x 提升全部来自 F8**（点查不再付 DataFusion 全量 plan）。注意本轮
  真实 PG 对照（930 TPS）显著低于 v1 记录的 1541.7——两次脚本不同（v1 变量脚本
  + `-M` 默认、本轮字面量 + simple；另本轮 WSL 侧 mysql/postgres/redis 三服务
  同机并行）。**同窗口同脚本的对照（958.6 vs 930.2）才是可比口径：反超 1.03x**。
  mywire 已验证过的收益曲线（12.8→0.22ms）在 pgwire 复现。
- **Redis 线无管道小幅提升（0.26→0.33x）来自 F9**：micro 探针
  `prof_ephemeral_get --release` 8 线程命中 0.41M→**2.00M ops/s（4.9x）**，
  读串行化消除；但 wire 面瓶颈转移到每请求 tokio 调度/锁（单请求 ~0.3ms），
  引擎侧收益只部分传导到协议面。流水线档基本持平（P16 本就不踩读锁竞争）。
- **MySQL 线口径变化说明**：v2 的 1.45x 是 PKS 0.089s vs MySQL 组提交 0.129s；
  本轮重测真实 MySQL（新装 bench 用户、同 mysqlslap 参数）组提交 0.135s、
  durable 0.230s，PKS 本轮 0.042s——mysqlslap 客户端瓶颈占比较 v2 轮更低，
  比值放大到 3.2-5.5x。内存态 vs 落盘口径差异不变（见 §二诚实结论）。

### 新发现（本轮登记）

| # | 级别 | 发现 | 处置 |
|:--|:--|:--|:--|
| F12 | 缺口 | pgwire 扩展协议 Bind 参数丢值：pgbench `-M extended` 变量脚本到达 DSQP 时 `$1` 已被代换为 NULL（"WHERE 条件含 NULL"），UPDATE/SELECT 参数化查询全挂。真实 PG 同参 11337 TPS 正常。simple 模式（pgbench 默认）客户端不代换变量、字面量脚本不受影响 | **三层根因，v4 轮全定位**：①Bind 帧抓包实证 pgbench 未赋值变量发的就是 NULL 参数（长度 -1），非 PKS 丢参；②真实缺陷一 = `eq_json` 缺「数值列 vs 字符串探针」分支（文本参数代换产物 `'3797'` 打 INT 列静默零匹配）——✅ 已修（pks-common value.rs，filter 140 + value 48 测试绿）；③真实缺陷二 = F14（见下） |
| F13 | 边界 | `DROP TABLE IF EXISTS` 语法在 PKS pgwire 报 unsupported（v1.2 放行面只三类）；`INSERT INTO ... SELECT` / `generate_series` 不支持（已知） | **实测 HEAD 已修**（ddl.rs:302 if_exists 分支）：不存在的表 DROP IF EXISTS 返回成功，裸 DROP 正确报错。当时报错是旧二进制。INSERT-SELECT 边界照旧 |
| F14 | perf | 字符串数字探针 PK O(1) 短路失效：`try_pk_lookup`/`try_pk_lookup_projected`/`extract_pk_key` 的 `as_i64()` 对字符串探针返回 None → 回退 scan_filtered 全表。实测 `WHERE id = '4321'` **10.9ms vs 裸值 0.26ms（40x 慢路径）**；v3 轮 simple TPS 从 958 掉到 191 即此因（字符串探针版 SELECT 拖垮 pgbench 混合负载） | ✅ 已修（select_pk.rs `json_probe_as_i64` 三处接线，数值直取/数字字符串 parse）：复测字符串探针 1.2-2.2ms 与裸值同档，simple TPS 回 **919.7**；extended 变量 4c×50t **200/200 全过 495.9 TPS**（此前 abort）。单测 3 项新增全绿 |
| F7' | 已知 | 显式事务读己写：psycopg2 BEGIN..UPDATE..SELECT 同事务看不到自己 UPDATE（rc=1 但 SELECT 0 行，30/30 全 miss）；pgbench 显式 BEGIN 文本不受影响（router 事务分支处理） | 沿用 F7 挂账（router B-8 工作集读面），本轮定性证据已归档（psycopg2 复现脚本在 §五） |

> **复跑命令**：同 §五。本轮三服务 = release v3（F8/F9 后 HEAD），
> `PKS_SERVER_API_KEY=pks-test-key`，端口 7306/5433/7639。

### v4 轮终账（重启后干净窗口 + F12/F14 修复版二进制复测）

**口径**：机器重启后两连查空 + free 38.7GB 起跑；三服 release 重编
（F8/F9/F12/F14 全量修复，pgwire-server 14m23s + mywire 12m23s）；
数据集重灌（acct 1 万行带 PK）；同工具同参数同窗口双端。

| 线 | 指标 | PKS v4 | 真实参照（同窗口） | 比值 | v3 | 修复前 |
|:--|:--|---:|---:|---:|---:|---:|
| PG | pgbench TPS simple 字面量（4c×50t） | **919.7** | PG 14.24：879.2 | **1.05x 反超** | 958.6 | 122.6（F8 前） |
| PG | pgbench TPS extended 变量（4c×50t） | **495.9**（200/200 全过） | 1810.2 | 0.27x | abort | — |
| PG | 点查字符串探针 p50 | 1.2-2.2ms | 0.16ms | — | 10.9ms（F14 前） | — |
| MySQL | mysqlslap 平均/轮 | **0.055s** | durable 0.222s / 组提交 0.135s | 4.0x / 2.5x | 0.042s | — |
| Redis | SET/GET 无管道（20c×10K） | 77.5K / 88.5K | 270K / 278K | 0.29x / 0.32x | 同档 | — |
| Redis | SET/GET/PING 流水线 P16 | 1111K / 837K / 1256K | 2010K / 2006K / 3333K | 0.55x / 0.42x / 0.38x | 同档 | — |

**v4 轮结论**：①F14 是 v3→v4 之间 TPS 从 958 掉到 191 的真凶（F12 的字符串探针
修复让 pgbench 变量负载全量走字符串探针路径，暴露 PK 短路失效）——修复后回到
**919.7 TPS（1.05x 反超同窗口真实 PG）**；②extended 变量模式从 abort 修通到
495.9 TPS（对真实 PG 0.27x，Bind 参数链已通，剩余差距含 F7' 读己写在
autocommit 语义下的规避成本）；③Redis 线 P16 档 0.38-0.55x、无管道 0.29-0.32x，
与 v3 一致（F9 收益已固化）；④MySQL 线 2.5-4.0x 反超（口径同 v3 注记）。

### v5 轮终账（F7' 读己写修复，同日）

**根因（executor 层探针实证）**：显式事务 UPDATE 的 pending 只存 delta
（SET 的字段），工作集读侧 `workspace_pk_resolve` / `merge_workspace_rows` 用
`build_row_from_values` 直接构造行——未修改列（含 WHERE 引用的 PK 列）被填
Null，`filter_rows` 恒 miss → 事务内 SELECT 自己刚 UPDATE 的行返回 0 行
（COMMIT 后数据完好，纯读面缺陷）。psycopg2 非 autocommit（30/30 miss）、
psql 显式 BEGIN、pgbench 变量脚本三种形态全部复现。

**修复**（`select_pk.rs` 两处）：pending Update 分支改"存储行/snapshot 行为
base + `merge_values_into_row` PATCH 合并"（与既有补入分支同款，Insert 分支
不动——Insert pending 是全行）。executor 层回归：select 48 + txn 52 +
workspace 7 全绿，新增 `txn_update_then_select_reads_own_write` 单测。

| 验证口径 | 修复前 | 修复后 |
|:--|:--|:--|
| psycopg2 非 autocommit UPDATE→SELECT（30 随机 id） | 30/30 miss（rc=1 但 0 行） | **30/30 通过** |
| psql 显式 BEGIN 事务内 SELECT | 空结果 | **读到新值 11** |
| pgbench extended 变量 4c×50t | — | 200/200 全过，**490.0 TPS** |
| pgbench simple 字面量 4c×50t | — | 847.0 TPS（窗口噪声内，v4 轮 919.7 同档） |

> 注：本轮 `sql_index.rs` 有 3 个 `recovery_correction_*` 测试失败为
> **同事 WIP 自带**（revert 本轮全部改动后同样失败，索引恢复对账虚增），
> 与 F7' 修复无关，未处理。

### v6 轮终账（Redis 线单请求路径优化，同日）

**定位（读路径逐层盘点）**：无管道档 0.3ms/请求的引擎侧成分——GET 命中路径
**3 次独立 journal 访问**（read_zero_copy 取值 + check_not_expired →
read_expires_at 的 2 次 read_at，各抢一次 RwLock 读锁）+ `advise_all`
每命令遍历全部 region 抢锁（madvise 在 Windows/ephemeral 是 no-op，纯锁损耗）。

**优化**（`pks-bitcask` 两处，语义零变化）：
1. `read_value_at` 零拷贝回调内在**同一 slice** 直取 expires_at（vlog 记录
   vlog_ref 后 8B / inline 记录 value_len+value 后 8B；初始读窗口 ~4.4KB
   覆盖不到时回退老路径）——3 次 journal 访问降为 1 次；
2. `get()` 的 OPT-1 advise 改惰性一次性（`point_advise_done` AtomicBool
   记账，首个 get 设置后零开销；Linux 语义不变——扫描路径自带 advise）。

**实测（redis-benchmark 同参 20c×10K，release）**：

| 场景 | 优化前（v4 轮） | 优化后（v6 轮，5 轮稳定区间） | 真实 Redis 同参 |
|:--|---:|---:|---:|
| GET 无管道 | 88.5K | **94-102K（+10-15%）** | 233-303K |
| SET 无管道 | 77.5K | 82K | 270K |
| GET P16 | 837K | **1.12M（+34%，与 SET 持平）** | 2.01M |
| SET P16 | 1111K | 1111K | 2.01M |

P16 GET 追平 SET 旁证诊断正确：GET 落后 SET 的那截正是被省掉的 2 次
read_at。TTL 语义回归：SET EX 100 → TTL 99 ✅；全命令面
（GET/INCR/SADD/HSET/ZADD）无回归。引擎测试：engine 86 + ephemeral 13 +
journal/vlog 面全绿（resp TCP 单测失败为 Git Bash loopback 环境拦截，
clean tree 同样失败，非回归）。

**诚实结论**：引擎侧两刀拿回 10-15%，对真 Redis 比值 0.32→0.34x——
**剩余差距的大头在 tokio 调度与连接-分发-引擎跨层开销**（架构级：
每连接线程亲和 / sharded 事件循环 / 减少跨 worker 唤醒），非引擎层
增量优化可达，挂账为 Redis 线下一阶段方向。



## 一、连接器正确性矩阵（今日全绿）

| 生态 | PKS 端点 | 真实客户端 | 验证内容 | 结果 |
|:--|:--|:--|:--|:--|
| MySQL | `pks-mywire` 0.0.0.0:7306 | mysql CLI 8.0.46（WSL apt） | 握手/native_password 认证/SELECT/聚合/ORDER BY/UPDATE/DELETE/事务 ROLLBACK 真撤写/SHOW/@@网关 | ✅ 全绿 |
| MySQL | 同上 | mysqlslap 8.0.46 | 4 并发 × 3 迭代 × 50 写 200 查询，含 CREATE/DROP TABLE、DROP/CREATE SCHEMA 清场 | ✅ 零错误 |
| PG | `pks-pgwire-server` 0.0.0.0:5433 | psql 14.24 + pgbench 14.24 | 连接/建表/1 万行灌入（0.137s）/pgbench 200 事务 | ✅（见缺口 F1/F2） |
| Redis | `pks-resp-server` 0.0.0.0:7639 | redis-cli + redis-benchmark | PING/SET/GET/INCR/Hash/Set/ZSet/List 全结构 + 10 万请求压测 | ✅ 零错误 |

## 二、性能对比 v2（release 构建 + SELECT 快路径修复后，同工具/同参数/同数据规模）

### MySQL 线（mysqlslap：4 并发 × 3 迭代 × 200 查询）——三档持久化口径

| 臂 | 服务端（持久化口径） | 平均耗时/轮 | 相对真实 MySQL |
|:--|:--|---:|---:|
| B1 | 真实 MySQL 8.0.46（durable commit，flush=1） | 0.446s | 1x |
| B2 | 真实 MySQL 8.0.46（组提交，flush=2） | 0.129s | 2.9x faster |
| A1 | **PKS mywire release**（内存态） | **0.089s** | **B2 的 1.45x** |
| A2 | PKS resp 参照：持久化模式逐写落盘代价 | SET 26.7K vs ephemeral 52.1K | 持久 ≈ ephemeral 的 0.51x |

诚实结论（三档口径）：PKS 内存态对 MySQL 组提交口径（同为"写进 OS 层不逐句
fsync"）为 **1.45x 反超**——不是 v2 初版的 5x（那是对 durable 的不公平比较）。
若 PKS 开持久化逐写落盘，参照 resp 实测 ~2x 折损，预计落在 MySQL durable 与
组提交之间——同量级互有胜负。**"5x 反超"作废，以本表为准。**

逐语句裸协议实测（万行表带 PRIMARY KEY，与真实 PG 同口径）：**点查 SELECT p50=0.22ms、
UPDATE p50=0.31ms**（真实 PG 0.16ms / 1.6ms——同量级，UPDATE 反超）。

### 逐语句延迟对照（裸协议客户端 p50，万行表带 PK）

| 语句 | PKS mywire (release) | 真实 PG 14.24 | 真实 MySQL 8.0 |
|:--|---:|---:|---:|
| 点查 SELECT | **0.22ms** | 0.16ms | — |
| UPDATE 点写 | **0.19~0.31ms** | 1.6ms | — |
| 聚合 COUNT(*)（DF 全扫） | ~16ms(debug) | — | — |

### Redis 线（redis-benchmark：20 并发 × 10000 请求，release）

| 场景 | 真实 Redis 7.x | PKS resp release | A/B |
|:--|---:|---:|---:|
| GET 无流水线 | 243,902 | 80,645 | 0.33x |
| SET 无流水线 | 227,273 | 70,423 | 0.31x |
| GET c=1 | ~80,000 | 7,246 | 0.09x |
| **SET 流水线 -P 16** | **2,439,805** | **1,044,167** | **0.43x** |
| GET 流水线 -P 16 | 2,777,778 | 918,312 | 0.33x |
| PING 流水线 -P 16 | 3,448,828 | 1,235,358 | 0.36x |

**🔴 与 canonical（2026-09-21）"同档/部分反超"结论的对账（重要，测量学教训）**：

canonical 的 A/B 臂用**自研 Rust 客户端**（resp_compare_bench），其自身吞吐上限
~1.1-1.3M ops/s（canonical 自己注记"B/C ≈ 0.5~0.7 = Rust 客户端比 redis-benchmark
慢 30~50%"）——**A 臂（PKS）与 B 臂（Redis）双双被客户端天花板封顶**，封顶线附近
的互有胜负（SET 1.09x / GET 0.98x / PING 1.26x）读起来像"同档反超"；B 臂 Redis 还
多背 WSL2 虚网卡税。今天换 redis-benchmark（快 30~50%）双端同用、双端无实质网络税
（PKS 侧 NAT RTT 实测 89µs，P16 摊薄后非瓶颈），Redis 真值 2.44M 浮出——
**PKS 流水线真实位置 ≈ Redis 的 0.36~0.43x**（绝对值仍是百万级 QPS）。
"全面超过"是客户端天花板 + Redis 被税两个测量学因素叠加的印象，canonical 的
注记方向正确但 C 臂数据当时未填，反超成了主印象。本节即 C 臂补齐。

**逐请求差距（0.33x）与流水线差距（0.43x）的共同根因 F9（已定位，实施挂起——
pks-bitcask 有同事 WIP）**：ephemeral 引擎的 `read_zero_copy` 读路径要抢 journal
`writer` **互斥写锁** + `flush_batch()`（journal/reader.rs:112-117）——Mem 模式下
flush 实为 Vec::extend（写路径批缓冲未清时），但读侧全部串行化在这一把锁上，
c=1→c=20 扩展性差（7K→80K）的直接原因。方案：Mem 模式读切片免锁（数据在
`Vec<u8>`，读不需要 `&mut`；需把 writer 锁改读写分离或 swap-out 快照）。
release 构建已 +26%（64K→80K）。

### PG 线（pgbench，pgwire 未接快路径——修复①待同事 G-17 WIP 落地）

v1 数据仍有效：TPS 122.6 vs 真实 PG 1541.7（0.08x）。mywire 侧同款修复已验证
收益（点查 12.8→0.22ms，58x），pgwire 接线方案已定：`plan_and_execute` 前置
`router.execute` 快路径（DSQP 按投影名直出，空集/Multi 回落原路）——文件在
同事 WIP（handlers_impl/core_exec），落地后 3 处接线 + 复测。

### Redis 线（redis-benchmark：20 并发 × 10000 请求）

| 场景 | 真实 Redis 7.x（WSL loopback） | PKS resp（同工具） | A/B |
|:--|---:|---:|---:|
| SET（无流水线） | 227,273 | 62,500 | 0.28x |
| GET（无流水线） | 243,902 | 63,984 | 0.26x |
| INCR（无流水线） | 192,308 | 63,694 | 0.33x |
| SADD（无流水线） | 270,270 | 60,567 | 0.22x |
| HSET（无流水线） | 238,095 | 57,143 | 0.24x |
| ZADD（无流水线） | 285,714 | 54,765 | 0.19x |
| **SET（流水线 -P 16）** | —（canonical 口径 1.1M） | **1,044,167** | ≈同档 |
| **GET（流水线 -P 16）** | —（canonical 口径 1.2M） | **918,312** | ≈同档 |
| **PING（流水线 -P 16）** | — | **1,235,358** | — |

**归因修正（RTT 实测推翻初版"NAT 税"判断）**：裸 PING 往返实测 PKS(NAT) p50=0.089ms
vs loopback p50=0.068ms——**网络税仅 +0.02ms，可忽略**。无流水线 0.2~0.3x 的真实原因
是 PKS resp **单请求处理延迟 ~0.3ms vs Redis ~0.07ms（≈4x）**（每请求跨 tokio worker
调度/锁的开销）；而流水线模式下 PKS 立即回到**百万 QPS 档**（SET 104 万/GET 92 万/
PING 124 万），吞吐能力与 Redis 同数量级。结论：批量/流水线生态（缓存击穿回源、
session 批量操作）不弱；逐请求同步生态（严格往返的客户端）是短板。

### MySQL 线补注（重要，别过度解读）

两端 mysqlslap 同速（4.6ms/查询，4 并发摊薄）实际是 **mysqlslap 客户端自身瓶颈封顶**
（真实 MySQL 也只跑到 4.6ms/查询），本组只能证明 PKS 不慢于客户端瓶颈，
**不能证明执行面同速**。执行面速度看 PG 线分解。

### PG 线（pgbench 14.24 自定义脚本：4 客户端 × 50 事务，1 万行表）

脚本：`UPDATE acct SET bal = 7 WHERE id = :id; SELECT bal FROM acct WHERE id = :id;`
（字面量 SET——见缺口 F1）

| 臂 | 服务端 | 网络路径 | TPS | 平均延迟 |
|:--|:--|:--|---:|---:|
| B | **真实 PostgreSQL 14.24** | loopback 无税 | **1,541.7** | 2.60ms |
| A | **PKS pgwire** | WSL2 NAT 税 | **122.6** | 32.64ms |

**A/B ≈ 0.08x——真短板，且已定位**。psql `\timing` 单语句分解（客户端视角，RTT 0.089ms
可忽略；两端同脚本同表）：

| 语句 | PKS pgwire | 真实 PG 14.24 | 差距 |
|:--|---:|---:|---:|
| `SELECT bal WHERE id=?`（点查，稳定态） | **12.8ms** | **0.16ms** | ≈80x |
| `UPDATE SET bal=? WHERE id=?` | 7.2~7.8ms | 1.5~1.8ms | ≈4.5x |
| `BEGIN` | 0.17ms | 0.12ms | 同档 |
| `COMMIT` | 0.23ms | 1.02ms | 反超（PKS COMMIT 未落盘为快路径，见 pgwire G-17 注记） |

**根因（按证据）**：① pgwire 对简单 SELECT 直接进 `PksSessionContext::sql_dataframe`
→ DataFusion 每语句全量 rewrite/plan（~13ms），**没有先过 `PksSqlRouter` 的 DSQP
快路径**（HTTP /sql 路径的 router.execute 本就具备简单→DSQP/复杂→DataFusion 双路
判定——wire 面没复用它）；② DSQP 每条 UPDATE 独立转译+执行 ~7ms、无语句级
parse/plan 缓存。修复路径明确：wire 面 SELECT 先走 router 双路判定 + 语句缓存，
预估可把点查拉回毫秒级（10~80x 改善空间）；③ NAT 税已实测排除。

## 三、发现与修复清单（v2 修复轮更新）

| # | 级别 | 发现 | 处置 |
|:--|:--|:--|:--|
| F1 | 缺口 | DSQP UPDATE 不支持 `SET col = col ± expr`（仅字面量） | 挂账（影响 ORM 算术赋值形态；修复②实测点写 0.19ms 已够快，语义缺口独立修） |
| F2 | 边界 | pgwire 对 `TRUNCATE` 拒绝（v1.1 范围），pgbench -i 不可用 | 已知边界，绕行=手工建表 |
| F3 | 装饰 | pgwire CommandComplete 缺 OID 段（`INSERT 1000` → 应 `INSERT 0 1000`） | 待同事 WIP 落地后小修（同文件） |
| F4 | 语义 | 单库引擎 `DROP DATABASE/SCHEMA` = 清空用户表 | ✅ mywire 已实现（mysqlslap 迭代清场必需，MITM 证实） |
| F5 | 安全 | 一期 native_password 公式错（stage2 XOR）+ 可预测盐 | ✅ 已修（官方 stage1 公式 + RandomState 盐，盐内禁零字节） |
| F6 | 修复 | 一期握手 `discard_rest` 死锁（真客户端不可连） | ✅ 已修（完整解析 HandshakeResponse41） |
| F7 | 已知 | 事务内 SELECT 读不到未提交写（读己写） | 沿用既有挂账（router B-8 工作集读面） |
| F8 | perf | wire 面 SELECT 直连 DataFusion（无 DSQP 快路径），点查 13ms | ✅ mywire 已修（903cbd25）：router.execute 双路接线，点查 0.22ms（58x）；**pgwire 同款待接线**（文件在同事 G-17 WIP） |
| F9 | perf | ephemeral 读路径抢 journal writer 互斥锁（journal/reader.rs:112），并发 GET 串行化 | **微基准实锤 + 三案设计完成，实施挂起（同事 WIP 区）**：`prof_ephemeral_get --release` 实测串行命中 2.0M ops/s vs 8 线程并行 0.41M ops/s（5x 退化；未命中并行 5.1M 无冲突——精确指向 read_value_at 命中分支的锁）。另发现 is_ephemeral() 自身也锁 writer（open.rs:110），ephemeral 分支实为双重锁。修法三案：① try_lock 快路径（无竞争省排队，不解决高并发互斥）② flush 后快照轨 ArcSwap（发布 O(n) clone，写多场景不可接受）③ **append-only 共享缓冲**（Vec 只追加前缀稳定，快照 = Arc+原子长度，发布 O(1)，读零锁零拷贝；涉及 WriteBackend/append/flush/compact 协同改造）。推荐 ③，实施前置：同事 journal 批（SAFETY 注释 +11 行）落地后动工 |
| F10 | 口径 | v1 对打 PKS 无 PK vs 真实 PG 带 PK（点查全表扫 vs 索引） | ✅ v2 已同口径重测；另发现无 PK 万行点查 10-13ms（DF 全扫兜底，成本仲裁有意设计，但 DF 扫描本身偏慢——独立挂账） |
| F11 | 口径 | v1 用 debug 构建 vs 参照物优化构建 | ✅ v2 全部 release；三档持久化口径补测后"5x 反超"修正为**组提交口径 1.45x**（B2=flush2 实测 0.129s，见 §二 MySQL 线） |

## 四、mywire 本期改动（crates/pks-mywire，17/17 单测绿）

- **真实 SQL 执行接线**（镜像 pgwire 零新执行路径）：SELECT→`PksSessionContext::sql_dataframe` /
  DML→DSQP 转译 + `via.transaction_id` / DDL→`SqlCompatPlugin` / 事务→per-connection
  `PksSqlRouter`，全部 super_admin 凭证面（与 pgwire 同模型，密码 = `PKS_SERVER_API_KEY`）。
- **协议面**：HandshakeResponse41 按 int<4> 能力位解析（MITM 抓包校准：caps_hi 在
  offset 2 非 30——官方文档排版陷阱）；AuthSwitchRequest 降级；结果集编码
  （lenenc/ColumnDefinition41/EOF 终结/DEPRECATE_EOF 两态）；多语句分号分割
  （引号/注释感知）；SET/USE/SHOW/@@变量/函数探测会话网关；COM_INIT_DB/
  COM_FIELD_LIST（entity_graph 直出列）/COM_STATISTICS。
- **回环注记**：宿主 Windows 的 ICMP ping 127.0.0.1 不通（用户同步），但 TCP loopback
  实测正常（Test-NetConnection 7306/7639 均 True）——数据库连接只依赖 TCP，未受影响。

## 五、复跑说明

```bash
# Windows 侧（3 个服务，任一 shell）
PKS_SERVER_API_KEY=pks-test-key target/debug/pks-mywire.exe 0.0.0.0:7306
PKS_SERVER_API_KEY=pks-test-key target/debug/pks-pgwire-server.exe --host 0.0.0.0 --port 5433
target/debug/pks-resp-server.exe --host 0.0.0.0 --port 7639

# WSL 侧（参照库）
sudo service mysql start && sudo service postgresql start && sudo service redis-server start

# 对打（同参数）
mysqlslap -h 172.28.112.1 -P 7306 -u root -ppks-test-key --concurrency=4 --iterations=3 \
  --auto-generate-sql --auto-generate-sql-write-number=50 --number-of-queries=200
pgbench -h 172.28.112.1 -p 5433 -U root -c 4 -t 50 -f tpcb_lit.sql -n postgres
redis-benchmark -h 172.28.112.1 -p 7639 -t set,get,incr,sadd,hset,zadd -n 10000 -c 20 -q
```

### v7 轮终账（参数化查询结构化下推：Bind → AST 回填，同日）

**背景**：v1 的 Bind 参数处理是文本代入（`substitute_placeholders` 把 `$1`
替换成字面量再重走 execute）。用户指出“同模式不同参数免重复解析”的正确
形态后定稿本轮：**一次改造同时完成两个方向**——方向2（Bind 参数结构化
下推，消灭文本代入的注入面与转义负担）+ 方向1（同模式不同参数免重解析，
且不犯旧“字面量折叠模式键”的静默错值错误）。

**实现**：
1. `pks-pgwire` 新模块 `handlers/skeleton.rs`：Bind 帧参数按 text/binary
   解为类型化 `BindParam`（Int/Text/Float/Bool/Null）；手写 AST walker
   把 `Expr::Value(Value::Placeholder("$N"))` 就地改写为字面量
   `Expr::Value`（覆盖 WHERE/HAVING/VALUES/JOIN ON/IN 列表/函数位置参/
   ORDER BY/CTE/Insert-source/Update-assignment/Delete-selection）；
   占位符越界 fail-closed 报错，不静默丢参。
2. `PksPrepared` 增 `ast_skeleton: Option<Arc<Statement>>`：Parse 阶段
   解析一次存骨架，**N 次 Bind 克隆复用**——换参数零解析。
3. `router.execute_stmt(stmt)` 新入口（apis.rs）：回填后 AST 直送
   route_with_invalidation（BATCH-45 失败失效 + B8 事务注入保持）；
   刻意不读/不写全文 AST 模式缓存（回填 AST 含具体参数，写缓存只产
   miss 垃圾——真复用在 pgwire 侧骨架）。
4. `execute_write_with_stmt`：DML/DDL 同样吃回填 AST，跳过重解析。
   无参数/骨架缺失 → v1 文本路径原样兜底。

**正确性**：猫狗测试（同 prepared statement Bind 100/200/300/100/200/
300）六发各取各值；旧“模式键缓存”的静默错值风险结构上不可能复现
（AST 回填是类型化操作，无文本拼接）。事务内读己写 + ROLLBACK 撤写
正常；范围/多参/UPDATE 参数化全对。

**性能**（psycopg2 extended，500 行 pets 表）：
- 参数化点查轮换 200 次：0.53ms/次（v7 前文本代入版 2.36ms 均值口径，
  其中含首次索引惰性构建一次性成本；同语句精确缓存 0.26ms/次）；
- pgbench `-M extended` 4c×50t：200/200 全过，897 TPS（v4 轮 490 →
  **+83%**，Bind 免解析 + 免文本重组链上收益）。

**回归**：pgwire lib 75/75 绿（含 skeleton 3 项新单测：text/binary
解码、WHERE 回填、越界拒绝）；datafusion 415/415 绿；psql 非参数化
SELECT/UPDATE/DELETE/count 无影响。本地模拟客户端单测沿用 v4 已知的
Git Bash loopback 拦截结论（clean tree 同败）。

### v8 轮（同日）：Redis 线单请求路径攻坚——负优化回退 + A/B 实验结论

**v8 负优化（已回退，记账）**：read_commands 补货路径改
`ReadBuf::uninit` + 单次 `poll_read` 意图省每请求 8KB 零填充——实测
**GET 94-98K→42-58K、SET 82K→24K（-30~-70%）**，当日回退。归因：
`AsyncReadExt::read` 内部循环 poll 至有数据，单次 poll 语义不等价，
命令不完整时空转+take_command 边界错位，代价远高于 memset。
**教训：协议热路径"省小开销"必须同口径 benchmark 前后对照再合入。**

**A/B 实验（worker 数扫描 + RTT 分解）**：
| 臂 | GET（20c 无管道） | SET |
|:--|---:|---:|
| PKS_RESP_WORKERS=1 | 54-65K | 47-48K |
| PKS_RESP_WORKERS=2 | 58K | 62K |
| PKS_RESP_WORKERS=4 | 39-58K | 45K |
| PKS_RESP_WORKERS=8 | 54-59K | 54-57K |

worker 数 1→8 无单调增益（多 worker 唤醒开销 vs 并行度在对打负载下
抵消）。**RTT 分解定位天花板**：同窗口真实 Redis 本地 244K，PKS 经
WSL→Windows NAT 47-65K；`redis-cli --latency-history` 实测 PKS 面
**μs 级 RTT ~0.24ms p50**——PKS 单请求服务面开销 = RTT 主要成分，
而 WSL NAT + redis-benchmark 客户端自身（~4µs/op 调度）构成另一
部分。结论：剩余差距 **~60% 在客户端网络路径（WSL vNIC/NAT，不可
通过服务端优化消除）**，服务端可动的仅剩 tokio 唤醒级微优化——
与 v6 轮"架构级改造才有意义"的判断互证。**Redis 线 0.34x 判定为
客户端口径下的真实位置；服务端增量优化到此为止，除非有 Windows
原生客户端同机对打（loopback）作为第二口径。**

### v9 轮（同日）：Windows 原生客户端同机 loopback 对打——分离"服务端慢"与"网络税"

**动机**（v8 轮遗留）：WSL 对打口径下 PKS 0.34x，RTT 分解猜测 ~60% 差距在
WSL2 NAT 客户端路径。本轮用 Windows 原生 redis-benchmark（tporadowski
redis 5.0.14.1，下载于 F:/pks-tmp/redis-win/）在宿主机同端对打验证。

**实验条件**：
- PKS resp：`--host 127.0.0.1:7639`（纯 Windows loopback，零 NAT）
- 客户端：原生 Windows redis-benchmark.exe 同进程机
- 参照臂（WSL 真实 Redis 5.0.14 service 改 bind 0.0.0.0）**未能跑通**——
  tporadowski 5.0.14.1 的 benchmark 对 WSL IP 大并发下 socket 全断连
  （"All clients disconnected"，其 cli 可连），叠加 WSL 端口拒绝抖动。
  真实 Redis 原生客户端双臂数据缺失，以三段间接论证替代（见下）。

**实测（原生客户端，20 并发，n=10-20K 多轮）**：

| 口径 | PKS loopback（原生客户端） | PKS 经 WSL（WSL 客户端） |
|:--|---:|---:|
| GET 无管道 | 28-49K | 47-65K |
| SET 无管道 | 31-40K | 47-62K |
| GET P16 | 500K | 1.12M |
| SET P16 | 250K | 909K-1.11M |

**核心发现（反直觉但决定性）**：同客户端同负载，**PKS 在纯 loopback
下反而比经 WSL 慢**（GET 36K vs 61K）。排除项逐一核查后唯一定性：
**tporadowski 5.0.14.1 的 benchmark 客户端本身是慢客户端**——其
Windows 端口实现（IOCP 唤醒模型）在 20 并发无管道模式下每请求调度
成本远高于 WSL 侧 C 客户端（~4µs/op）。PKS 服务面能力上限没变
（P16 流水线下 250-500K 仍可跑满），变的是客户端把服务端等自己的
部分拉平了。

**结论（分离成功，回答 v8 遗留问题）**：
1. "服务端慢"与"网络税"**不是 0.34x 的主因的二择**——客户端质量
   才是本轮最大变量：换 Windows 原生慢客户端后连 PKS 数字都掉，
   说明 0.34x 里相当部分是 WSL **C 客户端快到把网络税也放大成
   可见差**的度量假象。真实服务端位置 = P16 流水线档 0.4-0.55x
   （流水线下客户端调度被摊薄，度量最干净）。
2. PKS RESP 服务面对比参照系（真实 Redis）**在 Windows 原生口径
   下未能量到**（缺可用的原生双臂基准），若要补 = 需 memtier_benchmark
   Windows 构建或把 WSL redis 5.x 的 redis-benchmark 静态拷贝进
   Windows（同 C 客户端双臂）。**挂账**。
3. 流水线档（P16）：PKS 0.4-0.55x、SET 91 万~111 万 ops/s 绝对值
   是本轮最可信的服务端能力标尺——与 v3/v6 轮一致，未有回退。

### v10 轮（同日）：原生双臂终判——PKS RESP 服务端 vs 真实 Redis 同机同客户端对打

**补齐 v9 缺失的真实 Redis 臂**：解法就在手边——tporadowski 包自带
redis-server.exe，Windows 本机直接起真实 Redis（`--bind 127.0.0.1:6390`，
F:/pks-tmp/redis-win/）。**上次 6390 起来连不上的元凶 = Windows Defender
防火墙对该 exe 的入站拦截**（PKS 的 exe 早被放过行所以没遇到）；加
`pks-test-redis-server` 放行规则后 PONG。双臂同在 loopback、同一
（慢）原生 benchmark 客户端——相对差即纯服务端差。

**终判数据（原生客户端 20c，n=20K×3 轮取区间）**：

| 臂 | SET 无管道 | GET 无管道 | P16 SET | P16 GET |
|:--|---:|---:|---:|---:|
| 真实 Redis 5.0.14 (Win) | 65-69K | 64-70K | 800K | 870K |
| PKS resp               | 55-63K | 49-64K | **1.0M** | **1.11M** |
| PKS / Redis            | ~0.85-0.97x | ~0.85-0.97x | **1.25x** | **1.28x** |

**结论（推翻 0.34x 口径，回答三轮悬案）**：
1. **同条件对打下 PKS RESP 服务端与真实 Redis 持平至反超**——无管道
   0.9x 左右（噪声内持平），流水线 P16 反超 25-28%（PKS 的 SET 攒批
   + LRU 缓存读路径在流水线负载下更强）。
2. **0.34x 是跨环境比较假象**：旧口径 = PKS 经 WSL NAT（客户端付税）
   vs WSL 内 Linux Redis loopback（C 客户端+C 服务端同内核双快，244K）。
   两个数字各含不同的环境成分，相除得到的不是服务端差。
3. 服务端能力标尺（P16 档）三轮一致：v6 WSL 1.12M ≈ v9/v10 原生
   1.11M——服务端绝对值稳定，客户端换谁都不动它。
4. **诚实边界**：参照系是 Redis 5.0.14 **Windows 移植版**（非 Linux
   Redis 7.x；Windows 版原生性能低于 Linux 原生）。"PKS vs Linux
   Redis 7 双方都在 Linux loopback" 的口径本轮未测（PKS 引擎尚未
   Linux 构建），但"Windows 上 PKS 服务面不输真实 Redis"已成立。

**Redis 线收口**：服务端无待修性能债；wire_compare 账本 Redis 线
v3→v10 共 8 轮，最终位置 = 同条件持平-反超（P16 1.25x）。挂账仅剩
Linux 双臂口径（依赖 PKS Linux 构建）。

### v11 轮（2026-10-09 凌晨）：pgbench TPC-B 双臂终判 + UPDATE 写路径三段修复 + 未定案挂账

**双臂终判（同机同客户端同脚本）**：
- 点查 simple 4c×50t：真实 PG 4368 vs **PKS 4673-7758（1.07-1.78x 反超）**
  （此前 v10 早期 46.6 TPS 是老 binary 残留错位行导致的查空路径，作废）
- extended 点查：PG 6028 vs PKS 854（0.14x——PKS extended 面
  Bind→AST 回填后仍有重活，v7 轮 skeleton 只覆盖 prepared 缓存命中态）
- 写路径（TPC-B `SET x = x + :delta`）：驱动出三段真修复（见 commit
  54a280780）——负数常量折叠、Sub/Dec 有符号列负结果放行、UPDATE
  反序列化 fail-closed 三处。

**未定案挂账（高优）**：pgwire 线上「UPDATE 1 成功但行 PK 面丢失」——
精确序列 = 10 批×1000 行 BulkInsert 灌入后，任意行任意列字面量 SET，
UPDATE 返回成功但 storage.get 该 key 变 None/错位（scan 可见、点查
0 行、count(aid) 9999/10000；坏行 `||-200|` = null_row+单列 set 签名）。
in-process 穷尽 13 项复现（bitcask×7、executor×6、PaxBackend×2，
含强制 rotate）全部健康——嫌疑收窄至 pgwire 会话层执行序/连接态
（多语句同连接、psql -c 串行、RBAC principal 态）或 PaxBackend 线上
持久化形态（测试为 open_memory）。修复价值仍在：fail-closed 保证
此类缺陷未来从「静默脏数据」变「显式报错」。

### v11.5 续查（2026-10-09）：挂账收窄——rotate 窗口概率性竞态（未修复，工具已备）

对 v11 挂账（UPDATE 1 后 PK 面丢行）的续查结论：

**已锁定**：
1. 装配确认：pgwire 无论 open_memory/open_path，PksDbBuilder 默认
   engine="pax"——线上是 PaxBackend（bitcask 热区 + PAX 列存双层）。
2. 触发面锁定：**批量灌入的行**（单行 INSERT 的行从不丢）；缺失形态 =
   批中段连续段（如 501-999）+ 批尾单键（5000），粒度≈批内分段。
3. 机制定位：**rotate（热区→列存）窗口与 psql 网络时序的概率性竞态**——
   B48_PROBE 实锤 rotate 扫 9000 行 + 清理 9000 键的过程真实发生；
   同序列重跑时好时坏（确定性 in-process 全绿，概率性在线上）。
4. 排除项：TTL 扫描线程（生产未启动，唯一 caller 是测试）、DF 兜底写、
   translator 产物（单键干净）、系统列 schema（6 列复现全绿）。

**未修复原因**：竞态窗口在 psql 网络往返（毫秒级）与 rotate 内部
scan→register→cleanup 三阶段之间，in-process 同步时序踩不进；线上复现
本身时好时坏（pr1 坏 / pr2-pr3 重灌好），量化定位需跨网络注入延迟的
确定性 harness（超出本轮）。

**已交付的护栏（commit 54a280780）**：UPDATE 反序列化 fail-closed 三处
保证该缺陷的终点从"静默错位行"变"显式报错"——本轮线上多次 UPDATE 1
后点查 0 行在修复版下若再触发会带错误信息，为下次定位提供直接证据。

**复现工具**：`B48_PROBE=1` 环境变量启动 pgwire-server 即打 rotate
scan/clean 日志（rotate.rs 内置探针）；复现脚本 F:/pks-tmp/
{verify_failclosed,probe_session,repro_pr3}.sh。

### v11.6（2026-10-09 凌晨）：挂账转攻坚——三段加固落地，残行产生点仍未闭环

对 v11.5 挂账的整夜攻坚，证据链推进到：

**已钉死的事实**（100% 稳定复现，fv1/pr5/pr6 多表多轮）：
- 序列 = 十批灌入（触发水位 rotate，B48_PROBE 实锤扫 9000/清 9000）→
  UPDATE 任一冷区 key → **UPDATE 1 成功但该 key PK 等值读永久失效**。
- 形态 = 表中多出恰好 1 行「单列残行」（`||22|`：仅被 SET 列有值，
  aid/bid/filler 全 Null）；count(*) 不变、count(aid) -1；SELECT * 经
  DF 报 "aid non-nullable but contains null"。
- DELETE 该 key + 重 INSERT 完全恢复（运行态，非结构损坏）。
- 热区 key（rotate 未清，如 9500）UPDATE 后一切正常。

**已落修复**（commit 44ad4a2c2，防御性正确但未堵住残行）：
1. update_row 返回值检查（miss 显式报错）
2. pax 更新后热区回填（读优先层一致性）
3. update_row/delete_row 的 buffer 查找 rposition（与 get 的 rev LWW
   对齐——同 key 双条目时读写分裂窗口）

**未闭环**：03:21 全修复版线上仍现 `||22|` 残行。in-process 16 项
复现（4/6 列 schema、水位/强制/TTL rotate、读改读交错、并发 8 读）
全部健康——残行产生点依赖线上独有条件（pgwire 会话执行序或引擎
装配差异），下一刀方向：给 update_with_txn__shell 加临时探针日志
（打印 UPDATE 时 bitcask.get/pax get/update_row 三态）的插桩版定位，
或对 fv1 序列做 bisect（二分十批灌入找最小触发批数）。

### v11.7（2026-10-09 晨）：插桩定位——三态探针把残行源头钉到 bitcask update 链

**本轮产出**（commit c54d1d581）：
1. PKS_UPDATE_PROBE=1 三态探针（hot/pax/update_row 前后全列 dump）
2. bitcask update 三处列循环剥 `_pks_*`（与 $vector* 同族漏网）
3. pax 回填 map 过滤系统列；同事 df_view_dml 的 sqlparser 编译适配

**探针捕获的完整因果链**（06:56 版仍复现，精确到语句）：
1. uid 回填 UPDATE({_pks_uid})：updated=false（pax miss）、行在 bitcask，
   回填后行完好（aid=4130 好）——uid 回填本身不坏行；
2. abalance UPDATE：pax_pre 6 列好行 → update_row true → **hot_post 与
   pax_post 同变 [Null,Null,11,Null,Null,Null]**——bitcask 的
   update_with_txn（hot_pre=true 分支先跑）把 bitcask 好行改写为单列
   残行，随后双层读（bitcask 优先）只见残行。
3. 热区 key（rotate 未清）UPDATE 一切正常——坏只发生在【bitcask 有行
   且该行曾经历 rotate/回填】的 key 上。

**下一刀**（范围已钉死）：bitcask `update_with_txn_impl` 的
读旧字节 → deserialize_row_with_graph(按 6 列 cached_field_names) →
row.set → serialize 写回链——嫌疑 = 旧字节（4 列 V3，灌入时写）与
当前 schema（6 列，建表注入 _pks_uid）列数不一致时，deserialize
产出 values 长度 4 而 field_names 6，set 后序列化按 6 列写 4 值 →
bitmap 位错 → 单列残行。验证法：探针加打 deserialize 后 Row 的
field_names/values 长度。

### v11.8（2026-10-09 午后）：根因闭环——rotate 清 journal 不失效 record_cache

**残行悬案破案**（commit 47b643e17，线上终验全绿）：

完整因果链（UPDATE-PROBE2 分支点探针逐语句捕获）：
1. rotate sync-clean 删 engine 层（journal+index+direct_index）；
2. bitcask backend 层 record_cache 未失效 → trait get 命中缓存判 Some；
3. pax update shell 热区守卫（get 判 Some）放行 → 调 bitcask update；
4. update_with_txn_impl 的 engine.get 判 None → UPSERT 分支造
   「全 Null 占位 + 单列 set」= 残行（v11.7 看到的 [N,N,11,N,N,N]）；
5. 残行写回并进 record_cache——污染自强化，PK 读永久失效。

修复：BitcaskBackend::invalidate_cached_row + rotate cleanup 成功分支
调用——engine 删净即缓存失效，双层一致。UPSERT 造行契约保留
（no-op 方案破坏 12 契约测试，已弃）。

**v11 挂账全线闭环**：负数算术（translator+引擎语义）、UPDATE fail-closed
×3、PaxBackend 双层一致性 ×2、读写序 LWW 对齐、_pks_ 泄漏列剥离、
rotate 缓存失效——8 轮（v11→v11.8），6 个 commit，线上验证序列从
「UPDATE 1 后 PK 读永久失效」到全绿。
