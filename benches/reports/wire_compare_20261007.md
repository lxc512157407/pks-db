# 三生态 wire 协议面对拍：连接器正确性 + 与真实库性能对比（2026-10-07）

> **修订 v2（同日修复轮）**：修复①/②（SELECT 双路快路径）+ release 构建 + 带 PK
> 同口径重测后，三线结论大幅更新。原始 debug/无快路径数据保留在文末附录供对照。
> 任务：MySQL wire 接入层（mywire）二期落地真实 SQL 执行后，三生态（MySQL/PG/Redis）
> 全部用**官方真实客户端**做连通性验证 + 与**真实参照数据库**的同参数性能对打。
> Redis 线已有成熟四臂口径（`redis_compare_canonical.md`，2026-09-21），本文沿用并补齐 MySQL/PG 线。
>
> ⚠️ **网络口径总注记**：PKS 三服务跑在 Windows 宿主（`0.0.0.0`，release 构建 v2），
> 客户端与真实参照库（redis-server/mysql-server/postgresql-14，apt 装于 WSL Ubuntu-22.04）
> 在 WSL 内。WSL→PKS 每连接过 WSL2 NAT；**RTT 实测 p50=0.089ms（loopback 0.068ms），
> 网络税可忽略**（v1 曾归因 NAT，已修正）。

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
