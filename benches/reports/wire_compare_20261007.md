# 三生态 wire 协议面对拍：连接器正确性 + 与真实库性能对比（2026-10-07）

> 任务：MySQL wire 接入层（mywire）二期落地真实 SQL 执行后，三生态（MySQL/PG/Redis）
> 全部用**官方真实客户端**做连通性验证 + 与**真实参照数据库**的同参数性能对打。
> Redis 线已有成熟四臂口径（`redis_compare_canonical.md`，2026-09-21），本文沿用并补齐 MySQL/PG 线。
>
> ⚠️ **网络口径总注记**：PKS 三服务跑在 Windows 宿主（`0.0.0.0`），客户端与真实参照库
> （redis-server/mysql-server/postgresql-14，apt 装于 WSL Ubuntu-22.04）在 WSL 内。
> WSL→PKS 的每条连接都过 **WSL2 NAT 虚网卡**（gateway `172.28.112.1`），参照库走
> WSL 内 loopback。所有 A/B 比值对 PKS **偏保守**（虚网卡税全记在 PKS 头上），
> 读法同 canonical 报告。

## 一、连接器正确性矩阵（今日全绿）

| 生态 | PKS 端点 | 真实客户端 | 验证内容 | 结果 |
|:--|:--|:--|:--|:--|
| MySQL | `pks-mywire` 0.0.0.0:7306 | mysql CLI 8.0.46（WSL apt） | 握手/native_password 认证/SELECT/聚合/ORDER BY/UPDATE/DELETE/事务 ROLLBACK 真撤写/SHOW/@@网关 | ✅ 全绿 |
| MySQL | 同上 | mysqlslap 8.0.46 | 4 并发 × 3 迭代 × 50 写 200 查询，含 CREATE/DROP TABLE、DROP/CREATE SCHEMA 清场 | ✅ 零错误 |
| PG | `pks-pgwire-server` 0.0.0.0:5433 | psql 14.24 + pgbench 14.24 | 连接/建表/1 万行灌入（0.137s）/pgbench 200 事务 | ✅（见缺口 F1/F2） |
| Redis | `pks-resp-server` 0.0.0.0:7639 | redis-cli + redis-benchmark | PING/SET/GET/INCR/Hash/Set/ZSet/List 全结构 + 10 万请求压测 | ✅ 零错误 |

## 二、性能对比（同工具、同参数、同数据规模）

### MySQL 线（mysqlslap：4 并发 × 3 迭代 × 200 查询，auto-generate 表）

| 臂 | 服务端 | 网络路径 | 平均耗时/轮 | 3 轮 min~max |
|:--|:--|:--|---:|---:|
| B | **真实 MySQL 8.0.46**（WSL loopback） | loopback 无税 | **0.229s** | 0.216~0.245 |
| A | **PKS mywire**（含 DSQP/DataFusion 全执行链） | WSL2 NAT 税 | **0.234s** | 0.228~0.243 |

**A/B ≈ 0.98x 真实 MySQL**——且 A 臂还背着 NAT 税，即插即用口径下与真实 MySQL 同档。
注：mysqlslap auto-generate 负载是小表点写点读（每值 50 写 + 混合查询），不代表分析面。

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

## 三、今日发现清单（真实客户端打出来的）

| # | 级别 | 发现 | 位置/证据 | 处置 |
|:--|:--|:--|:--|:--|
| F1 | 缺口 | DSQP UPDATE 不支持 `SET col = col ± expr`（仅字面量） | pgbench 实测报错 `translation failed: UPDATE SET bal: only literal values` | 登记兼容性挂账（影响 ORM 算术赋值形态） |
| F2 | 缺口 | pgwire 对 `TRUNCATE` 拒绝（v1.1 边界），pgbench -i 初始化不可用 | pgbench 实测 `unsupported statement`；绕行=手工建表 | 已知边界确认，pgwire v2 范围 |
| F3 | 装饰 | CommandComplete 标签缺 OID 段（`INSERT 1000` 应为 `INSERT 0 1000`） | psql 灌数时 `could not interpret result` 警告，功能无损 | pks-pgwire encode 层小修 |
| F4 | 语义 | 单库引擎的 `DROP DATABASE/SCHEMA` 落为「清空用户表」 | mywire `exec.rs drop_all_user_tables`（mysqlslap 迭代清场实测需要——MITM 证明其迭代间只发 DROP/CREATE SCHEMA、从不 DROP TABLE） | 本期实现，诚实注记：无 schema 隔离 |
| F5 | 安全 | 一期脚手架的 native_password 校验公式用了 stage2 双哈希 XOR（与官方 stage1 公式不符）+ 可预测固定盐 | mywire auth.rs 本期修复：`reply = SHA1(pw) XOR SHA1(salt‖SHA1(SHA1(pw)))`，盐熵 = RandomState 混 pid/纳秒；生产级随机盐仍挂 crypto-gm 二期 | ✅ 本期修复 |
| F6 | 修复 | 一期脚手架握手后 `discard_rest` 死锁（从未被真客户端连通过） | mywire serve.rs 本期完整解析 HandshakeResponse41 并逐命令应答 | ✅ 本期修复 |
| F7 | 已知 | 事务内 SELECT 读不到本事务未提交写（读己写挂账） | mywire 冒烟实测与 pgwire 文档边界一致 | 沿用既有挂账 |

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
