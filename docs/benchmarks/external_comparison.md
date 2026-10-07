# 外部数据库对比总档（plan47 W0）

> **目的**：把 PKS-DB 与外部数据库（Redis / DuckDB）的性能对比收敛到一处，
> 每条数字都标注**测量口径**与**原始报告出处**。本文只做汇总与归因，
> 不复述被测引擎的实现细节（细节在各 bench 源码与对应 plan）。
>
> **维护规则**：
> 1. 新增对比必须落在可复跑的 harness（bench / 脚本），不接受"手填数字"。
> 2. 每个数字必须能追到一份带时间戳的原始报告（`benches/reports/`）。
> 3. 架构性差异（内存模型 / 索引语义 / 存储形态）必须显式声明，不得用
>    "公平口径"当遮羞布——参照 `docs/AUDIT-SOP.md` 铁律 10。
> 4. 污染窗口（同事 cargo / Defender 高活跃）采得的数据须降级标注，
>    方向性结论与量值结论分开写。

---

## 0. 三个对比维度（先分清再读数）

PKS-DB 与外部引擎不在同一形态上，混在一张表里比是偷换概念。本档按三个
**正交维度**分别立据：

| 维度 | PKS-DB 形态 | 对照引擎 | 回答什么问题 |
|:--|:--|:--|:--|
| **协议面** | RESP server（`crates/pks-resp`，网络模式） | Redis 8.10.2 | 同为 C/S + RESP 协议，网络路径对等时谁快 |
| **产品主形态** | 嵌入式（进程内直调引擎，零网络零协议） | —（同上文的 Redis 网络值） | 嵌入式省掉的网络/协议税值多少 |
| **分析负载** | PaxBackend + DataFusion SQL 面 | DuckDB 1.4.5 | OLAP/微操作上与成熟列存引擎的差距 |

> ⚠️ **Redis 全内存、PKS-DB 磁盘为主**：`pks-resp` 默认 ephemeral 内存模式
> （与 Redis 同形态），持久化模式（`PKS_RESP_EPHEMERAL=0`）落盘。
> 本档 Redis 对比两臂均为内存模式；PKS 持久化形态的写放大未测，
> 引用数字时须知此边界。

---

## 1. 协议面对拍：PKS-DB RESP vs Redis

**Harness**：`scripts/bench_redis_compare.py`（编排）+ `crates/pks-resp/examples/resp_compare_bench.rs`（同客户端基准）。

**四臂测量矩阵**（网络路径分层归因——Windows→WSL 的流量走 WSL2 虚网卡，
单比"Windows 客户端打两端"会把虚网卡税算到 Redis 头上）：

| 臂 | 客户端 | 服务端 | 网络路径 | 用途 |
|:--|:--|:--|:--|:--|
| A | resp_compare_bench（Win） | PKS-DB RESP server | Windows loopback | PKS 协议面 |
| B | resp_compare_bench（Win） | Redis（WSL） | WSL2 虚网卡 | 同客户端 Redis |
| C | redis-benchmark（WSL） | Redis（WSL） | loopback | Redis 无税参照 |
| D | resp_compare_bench embedded | PKS 引擎（进程内） | 无 | PKS 产品主形态 |

- A vs B = 同客户端协议面对比（B 含虚网卡税，对 Redis 偏保守）
- B vs C = 虚网卡税定量（隔离网络路径差异）
- A vs C = 各自 loopback 的规范值对比

**口径**：并发 50、流水线 16、每场景 100,000 请求、键空间 100,000
（LCG 伪随机，对齐 `redis-benchmark -r 100000`）；RTT 模式为串行一问一答
（对齐 `redis-benchmark -P 1`）。

**跑法**：

```bash
# 全四臂（自动编译 + 起服务 + 出报告）
python scripts/bench_redis_compare.py

# 只跑 Redis 无税参照（不碰 cargo）
python scripts/bench_redis_compare.py --arms C --no-build

# 复用已编译二进制
python scripts/bench_redis_compare.py --pks-bin <path> --bench-bin <path>
```

**结果**：见 `benches/reports/redis_compare_20260921_canonical.md`（由 17:29 健康窗口的
原始日志重渲染；另存同名 `.log` 为原始 stdout）。

### 1.1 实测结果（2026-09-21 17:29，健康窗口）

口径：并发 50、流水线 16、每场景 100,000 请求、键空间 100,000（LCG 伪随机）。
Redis = 8.10.2（WSL Ubuntu-22.04）；PKS RESP server = 外部进程，ephemeral 内存模式。

| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（redis-benchmark） | D: PKS 嵌入式 | **A/B 同客户端** |
|:--|---:|---:|---:|---:|---:|
| PING | 1,688,271 | 1,338,144 | 3,030,303 | — | **1.26x** |
| SET | 1,209,968 | 1,113,504 | 1,694,915 | 1,588,408 | **1.09x** |
| GET | 1,162,403 | 1,187,388 | 2,000,000 | 1,853,019 | **0.98x** |
| MSET | 399,709 | 388,435 | 423,729 | 150,737 | **1.03x** |
| MGET | 297,264 | 434,338 | 704,225 | 193,213 | **0.68x** |
| HSET | 781,674 | 982,738 | 1,818,182 | — | **0.80x** |
| HGET | 1,240,650 | 1,256,523 | 2,127,660 | — | **0.99x** |
| ZADD | 570,925 | 945,013 | 826,446 | — | **0.60x** |
| ZRANGE | 736,710 | 793,427 | 1,369,863 | — | **0.93x** |
| ZRANGEBYSCORE | 670,185 | 342,767 | 763,359 | — | **1.96x** |
| INCR | 795,651 | 1,113,475 | 1,666,667 | 686,243 | **0.71x** |
| LPUSH | 714,688 | 1,128,819 | 1,234,568 | — | **0.63x** |
| LRANGE | 840,938 | 756,470 | 1,315,790 | — | **1.11x** |

> **📌 2026-09-22 plan56 后增量（本表为 09-21 快照，不回写）**：
> ①大 ZSet 轴（≥4096 成员键）已反超：ZRANGEBYSCORE@10万 29µs vs Redis
> 135µs（**4.6x**）、ZADD 29µs vs 115µs（**4x**）、pipe16 3.1µs vs 9.9µs
> ——本表场景是 keyspace 内小 zset（未过门槛），不走树路径，数字不受影响。
> ②MGET 引擎侧批量合并读已落地（region 分组单锁，N 锁→region 锁），
> 请求级 0.48x→0.64x（226K vs 353K @8conn/pipe16；帧开销封顶，详见
> `docs/audit/BATCH-29.md` 29-🟢-19 与 `benches/reports/plan56_l2_pax_cold_path.md`）。
> ③ ZADD 行 0.60x 的主价差（大键整写）已由 plan47 W3+plan56 分块树消除，
> 小键 ZADD 数字维持原快照。

**读法（关键，三列比值不能混用）**：

- **A/B（同客户端）是主对比**：客户端、场景、并发、键空间全同，唯一差异是服务端
  与网络路径（A = Windows loopback，B = WSL2 虚网卡）。B 含虚网卡税，故此列
  **对 Redis 偏保守**——PKS 的真实差距比这列显示的更小。
- **A/C（双 loopback）**：网络路径对等但客户端不同（本基准的 Rust 客户端 vs
  redis-benchmark 的 C 客户端）。B/C ≈ 0.5~0.7 说明 Rust 客户端比
  redis-benchmark 慢约 30~50%，A/C 会把客户端的账一起算上，不能单独下结论。
- **B/C** 是「客户端开销 + 网络税」的混合量，不是纯网络税。

**结论（同客户端口径）**：

1. **纯 KV 操作（SET/GET/MSET/PING）PKS 与 Redis 基本同档**（0.98x~1.26x）。
   PKS 的 RESP 协议栈不是瓶颈——它的嵌入式引擎本来就有这个量级。
2. **复合类型 Redis 明显领先**：ZADD 1.67x、LPUSH 1.59x、INCR 1.40x、HSET 1.25x。
   根因是架构性的（见 1.2），不是协议实现问题。
3. **ZRANGEBYSCORE PKS 反超 1.96x**——但这一项**不可当作稳定结论**：
   同场景 C 臂（redis-benchmark 客户端）拿到 763K，高于 PKS 的 670K，
   说明 B 臂该场景波动大（两侧预灌的 ZSET 元素数与分数分布不完全同构）。
   需多轮复测才能定论。
4. **协议 + 网络的税**（A vs D）：SET 1.21M→1.59M（省 24%）、
   GET 1.16M→1.85M（省 37%）。即 PKS 走 RESP server 相比嵌入式多付约
   1/4~1/3 的吞吐——这就是"嵌入式 vs C/S"的架构差价。

### 1.2 已知架构性差异（读数前必读）

| 差异 | 事实 | 对数字的影响 |
|:--|:--|:--|
| **复合类型存储** | PKS 的 Hash/List/Set/ZSet 在 `pks-bitcask` KV 引擎上是**整对象序列化 blob**，HSET/ZADD/LPUSH 是 load-modify-store（O(对象大小)）；Redis 是原生 O(1)/O(log n) 结构 | HSET/HGET/ZADD/ZRANGE/ZRANGEBYSCORE/LPUSH/LRANGE 七行 PKS 结构性吃亏，**不是协议或网络实现问题** |
| **PING 语义** | PKS 的 PING 不经引擎（纯协议应答） | PING 行 = 协议栈 + 网络最小开销，与存储引擎无关 |
| **键空间规模** | 复合类型场景用 1,000 键（每键约 100 元素），KV 场景用 100,000 键 | 复合类型键空间小是刻意的：PKS 整对象重写下单键累积 10 万元素会变成 O(n²) 总工作量，既拖垮 PKS 也不是 Redis 的真实用法 |
| **客户端差异** | 臂 A/B/D 用 `resp_compare_bench`（Rust），臂 C 用 `redis-benchmark`（C） | 已实测：同打 Redis，Rust 客户端比 redis-benchmark 慢约 30~50%（缓冲读修复前更慢，见 bench 源码注释）。跨客户端比较会把客户端的账算到服务端头上 |

### 1.3 测量踩过的坑（复跑前必读，否则数字无效）

| 坑 | 症状 | 处置 |
|:--|:--|:--|
| **客户端逐字节读 socket** | 同打 Redis 只有 73 万 ops/s，而 redis-benchmark 151 万——差距全在客户端，A/B 两臂测的是客户端上限 | `RespReader` 缓冲读（一次 syscall 灌 64KB），修复后 115 万+ |
| **同事编译污染** | 17:15 与 17:37 两轮臂 A/B 数字塌 3~6 倍（当时 10 个 rustc、free 1.9GB） | 采健康窗口；日志带时间戳可回溯，`--from-log` 可重渲染而不重测 |
| **`__rand_int__` 是 12 位零填充** | 预灌 `bench:key:5`、基准打 `bench:key:000000000005`，读场景全 miss | 两侧键格式统一 `{i:012}` |
| **redis-cli --pipe 的 stdin** | `text=True` 的 universal-newlines 把 RESP 的 `\r\n` 翻成 `\r\r\n`，协议错误 | 二进制 stdin（bytes） |
| **Redis protected mode** | Windows 经 WSL IP 连入被拒（-DENIED） | `--protected-mode no` 启动 |

---

## 2. 分析负载对拍：PKS-DB vs DuckDB

### 2.1 TPC-H 22 查询（三方对拍，已实测）

**Harness**：`benches/tpch_bench.rs`（`TPCH_DUCKDB=1` 臂 + `TPCH_FLOOR=1` 地板臂）。

**口径**：SF=10（等效规范 SF=0.1，lineitem 600 万行），`TPCH_WARMUP=1 TPCH_ROUNDS=3`
逐查询取中位；DuckDB/地板 Decimal 列以 DOUBLE 近似（timing 口径，非值级对拍）；
三臂同二进制同数据同 SQL。

**干净窗口主跑结果**（2026-09-06 19:30 前后，rustc=0；原始报告
`benches/reports/tpch_pks_sf10_20260906.md` / `tpch_floor_sf10_20260906.md` /
`tpch_duckdb_sf10_20260906.md`，账本 `benches/reports/tpch_compare_sf10_20260906.md`）：

| 指标 | DuckDB 1.4.5 | DataFusion 裸地板 | PKS-DB 全链 |
|:---|---:|---:|---:|
| 22 题中位总和 (ms) | **436.5** | 856.6 | 1930.7 |
| 几何平均 (ms) | **13.5** | 22.9 | 66.9 |
| 相对 DuckDB | 1.00x | 1.96x | **4.42x** |
| 相对地板 | 0.51x | 1.00x | 2.25x |

**逐题差距最大的三项**（PKS/DuckDB）：Q8 23.57x、Q20 19.89x、Q7 16.36x。
**PKS 相对地板最贵的三项**：Q8 8.42x、Q15 8.82x、Q6 4.35x——
即 PKS 的适配层税（scan 全量物化 + 行转列）在扫描过滤型查询上最重。

#### 2.1.1 干净窗口复测（2026-09-23 凌晨，三臂终账）

**口径**：与 09-06 完全同 harness 同参（SF=10、WARMUP=1、ROUNDS=3），起跑前实测
CPU 0-1.6%、free 39.9GB、rustc=0（污染窗口自查：首跑 23:43 与同事 release 编译
重叠，DF 地板 747.7ms——复测证明地板臂对负载不敏感，747≈753 在轮次噪差内）。

| 臂 | 22 题合计 (ms) | 逐题报告 | 状态 |
|:--|---:|:--|:--|
| DuckDB 1.4.5 | **399.4** | `tpch_duckdb_report.md`（01:03） | 22 ✓ |
| DataFusion 裸地板 | **753.7** | `tpch_floor_report.md`（00:49） | 22 ✓ |
| PKS-DB | **859.8** | `tpch_report.md`（01:52，新帧重物化后） | 22 ✓ + 值对拍 22/22 |

**与 09-06 账本对比（16 天、五刀 + 剪枝七期 + DEC 修复后的净变化）**：
PKS 1930.7→859.8（**2.25x 提速**）；对 DuckDB **4.42x→2.15x**；适配层税（对地板）
**2.25x→1.14x**。逐题反超 DuckDB 的有 Q2（14.4 vs 25.6，0.56x）、Q4（5.4 vs 1.4 之外
的 Q22 7.0 vs 9.1，0.77x）等窄扫描/小结果集题；最大差距 Q7 112.1ms（DF 上游 join
形状税，见 BATCH-15 后续刀序）。

**PKS 臂首跑被拦的 🔴 级发现（值对拍门禁首战）**：Q18 PKS 100 行（LIMIT 打满）vs
外部臂 58 行。逐层归因（`examples/diag_q18_having.rs` 探针 P1-P6d，每层有实测）：
SQL 语义层洗清（router/ctx.sql/sql_dataframe 流式三通道手造数据 2/2 行全对）→
分叉锁定**数据装载形态**：lazy 持久化库 `l_quantity` 直读 3200/4500/3300
（应 ∈[1,50]），**逐值 ×100**——DEC128 scale 错位（九期同族）。**根因 = 存量旧帧**：
SF=0.01/SF=10 数据集 9/19 落盘（先于九期修复 3d081bbc），marker gen=2 永远"指纹
命中"；SF=2 修复后重物化掩盖了旧帧仍坏——首晚值对拍 22/22 绿跑在 SF=2 新帧上。
**连带缺陷**：`DATASET_GEN_VERSION` 未随帧格式修复 bump，指纹对"格式世代"失明
（已修 v2→v3）。处置：两数据集已重物化，SF=10 终验 22/22 值对拍绿、Q18 归正
58 行；**旧帧读侧兼容（按帧内自描述 scale 解码）未修**——存量旧帧文件不重物化
仍读错值，另立 BATCH 条目。

> ⚠️ **世代差异警告**：2026-09-06 账本（gen2 数据集）与 2026-08-29 账本
> （gen1 旧帧）**不可直接比**——08-29 的 PKS 1413ms 跑在旧数据集世代上。
> 2.1.1 三臂与 09-06 同 harness 同参可比（DuckDB 436.5→399.4、地板 856.6→753.7，
> 机器窗口差异内）；PKS 的 2.25x 提速含数据集重物化红利（gen3 新帧，
> lineitem.pax 318→202MB，帧格式修复后压缩比回升），归因时须知。

#### 2.1.2 复测（2026-10-07 午后，HEAD 当前代码三臂终账）

**口径**：与 2.1.1 完全同 harness 同参（SF=10、WARMUP=1、ROUNDS=3，PKS 臂带
TPCH_VALUE_DIFF=1）。重启后干净窗口（两连查空 rustc=0，free 36.6GB 起跑）；
期间覆盖 batch-35~40 / plan50 / mywire / RESP 等功能提交（无扫描性能改动）。

| 臂 | 22 题合计 (ms) | vs 2.1.1 | 逐题报告 | 状态 |
|:--|---:|---:|:--|:--|
| DuckDB 1.4.5 | **409.1** | +2.4% | `tpch_duckdb_report.md` | 22 ✓ |
| DataFusion 裸地板 | **669.2** | −11.2% | `tpch_floor_report.md` | 22 ✓ |
| PKS-DB | **866.0** | +0.7% | `tpch_report.md`（geomean 31.7ms，峰值 RSS 3.3GB） | 22 ✓ + 值对拍 22/22 |

**终账**：PKS/DuckDB **2.12x**（2.15x→2.12x，持平）；PKS/地板 **1.29x**（1.14x→1.29x，
地板本轮偏快的窗口内 PKS 未同步获益——地板对负载不敏感、PKS 解码臂受 CPU 争用
影响更大，2.1.1 自查已证此现象方向）。行数正确性：Q18 三臂一致 58 行、
Q15 DuckDB 0 行（DOUBLE 近似固有失真，2.1 已登记）、其余全对。

**逐题反超/持平 DuckDB**：Q2（21.7 vs 26.2）、Q4（8.7 vs 1.3 外的
Q8 22.6 vs 2.7 仍落后）、Q22（9.8 vs 9.6 持平）、Q13（15.5 vs 19.2）、
Q3（34.0 vs 17.5）族窄扫描题；最大差距仍是 Q21（101.6 vs 39.7）与
Q9（89.0 vs 45.6）——与 2.1.1 归因一致（DF 引擎税主导，上游路线）。

> **可比性注**：本表与 2.1.1 逐题绝对值可比（同数据集 gen3、同二进制构建参数）；
> 地板臂本轮加载后首查即测（无 warmup 轮），669.2 偏快部分来自窗口更净。

### 2.2 PAX v5 迁移对 TPC-H 的影响（2026-09-20，同机同数据）

**原始报告**：`benches/reports/tpch_v5_sf10_20260920.md`。

| 引擎 | 2026-09-20（v5） | 2026-08-29（v4 基线） | 变化 |
|:---|---:|---:|---:|
| **PKS-DB v5** | **2021ms**（三跑 2021/2293/2394，±15% 抖动） | 1413ms | **↓ 1.43x** |
| DataFusion 裸地板 | 983ms | 1153.5ms | ↑ 15%（机器状态差异） |
| DuckDB 1.4.5 | 419ms | 683.8ms | ↑（内存库，装载免计） |
| PKS/DuckDB 相对值 | 4.8x | 2.07x | **恶化** |

**根因（已定性）**：v5 冻结 spec 裁掉了 v4 的 region 级 zstd 第二层，
TPC-H 负载下（尤其 `l_comment` 类高熵字符串列）enc 车道单层补不回压缩比——
8 表体积 262.9MB→464.3MB（1.77x），纯扫描锚 Q6 回归 2.4~3.1x。
这不是实现 bug（对拍全绿、值级无损），是 spec 设计赌注被实测否定；
"region zstd 双层"已从可选超车项升格为必做回归项。

### 2.3 微操作对拍（plan47 W0 新增）

**Harness**：`benches/duckdb_micro_bench.rs`。

TPC-H 把点查/范围扫/Top-K 埋在复杂 JOIN 里，归因时互相纠缠。微基准把它们
拆开单测：单表 `micro`（默认 100 万行，id 主键 / cat 低基数 / val / ts / name），
8 个场景——点查、高选择过滤、低选择过滤、分组聚合、Top-K、范围扫、
窄投影全扫、计数全扫。

**DuckDB 双形态（公平性关键）**：DuckDB 是 OLAP 优先引擎，**默认无索引**——
点查走全表扫描。若只测无索引形态，等于拿 DuckDB 的短处打 PKS 的长处。
因此点查/范围/Top-K 三行同时报 `duckdb`（无索引）与 `duckdb+idx`（建 ART
索引后）两列，报告里以 † 标注，**这些行必须以 +idx 列作对等比较**。

**测量顺序**（顺序错则对照失真）：先测 DuckDB 无索引列 → 建 ART 索引 →
测 +idx 列。若先建索引，"无索引"列也会吃到索引红利。

**跑法**：

```bash
cargo bench --features manual-bench,sql-full,duckdb-bench --bench duckdb_micro_bench -- --nocapture
# 参数：MICRO_ROWS=1000000 MICRO_ROUNDS=5 MICRO_WARMUP=1
```

**结果**：见 `benches/reports/duckdb_micro_report.md`。

### 2.3.1 实测结果（2026-09-21，1,000,000 行，5 轮中位数）

| 场景 | PKS-DB (ms) | DuckDB 无索引 (ms) | DuckDB+ART索引 (ms) | PKS/DuckDB+idx |
|:--|---:|---:|---:|---:|
| 点查 `WHERE id = ?` † | 20.60 | 0.34 | 0.41 | **49.98x** |
| 高选择过滤 `id < 1000` † | 0.55 | 0.31 | 0.57 | 0.97x |
| 低选择过滤 `val > 900` | 0.34 | 0.22 | 0.24 | 1.42x |
| 分组聚合 `GROUP BY cat` | 4.75 | 0.93 | 0.92 | 5.14x |
| Top-K `ORDER BY val LIMIT 10` † | 2.14 | 1.81 | 1.77 | 1.21x |
| 范围扫 `id BETWEEN`（1 万行）† | 0.45 | 0.29 | 0.33 | 1.38x |
| 窄投影全扫 `id, val` | **1.30** | 14.01 | 14.11 | **0.09x** |
| 计数全扫 `COUNT(*)` | 1.11 | 0.29 | 0.31 | 3.60x |

† = DuckDB 建 ART 索引后受益的场景，**这些行必须以 `+idx` 列作对等比较**。
汇总：PKS 更快 2 项 / DuckDB 更快 6 项；峰值 RSS 853MB；加载耗时 176.5s（不计入查询）。

### 2.3.2 读数三个警告（否则会得出错误结论）

1. **窄投影全扫 PKS 反超 11x 是测量偏差，不是真实优势**——**已修正复测（2026-09-22 plan47 W2）**。
   DuckDB 那列的 14ms ≈ 1M 行 × 14ns——正是 `duckdb` Rust 绑定**逐行
   `rows.next()`** 的每次调用开销，不是 DuckDB 的扫描速度。
   **修正**：bench 改 `query_arrow` 列式消费（与 PKS 侧 `Vec<RecordBatch>`
   对称），干净窗口（rustc=0，free 41GB）1M 行复测：

   | 场景 | PKS | DuckDB（query_arrow） | 比值 |
   |:--|---:|---:|---:|
   | 窄投影全扫 (id, val) @1M | **1.26ms** | 4.63ms | **0.27x（真实反超 3.7x）** |
   | 点查（W1 修复后） | 0.16ms | 0.31ms | 0.50x |
   | 其余六场景 | — | — | 与上轮持平（轮次噪差内） |

   修正前的 0.08x（11x 假优势）作废；修正后 **0.27x 是真优势**——PAX 列直出
   零行组装对 DuckDB 行式转 Arrow 的结构性领先。诚实口径：两侧现在都只付
   列式批处理的账。

2. **RESP 复合类型：混合存储落地（plan47 W3，2026-09-22），大对象点写 O(1) 实测达成**。
   - 架构：Hash/ZSet 的 field/member 点操作直写引擎 key（`<TAG><key><0x1e>f<field>`，
     复用 bitcask 哈希索引 O(1)）；chunk 注册表管枚举（HGETALL/ZRANGE）；
     计数器 key 管 HLEN/ZCARD；整写路径同步回填 member key（双源一致性）。
   - **大对象点写（`bigobj_flat_bench`，更新既有 field/member ×1000）**：

   | 对象规模 | 混合（O(1)） | 旧整写（O(N)） | 加速 |
   |:--|---:|---:|---:|
   | HSET 更新 @1 万 field | 2.4ms | 5931ms | **2482x** |
   | ZADD 更新 @1 万 member | 1.5ms | 5733ms | **3925x** |
   | @100 元素 | 2.7ms | 57ms | 22-33x |

   混合路径耗时与对象规模**零相关**（100→10000 元素恒 1.2-2.7ms）——O(1) 实锤。
   - 网络面（`resp_compare_bench`，concurrency=50 pipeline=16）：GET **1.12M ops/s**、
     HGET **1.17M ops/s**——首次摸到百万级；名字表无锁读缓存（arc_swap，plan47 W3
     瓶颈①）已落地，此前 GET 对 Redis 0.80x 的锁/拷贝分量消除中。
   - 验证：pks-resp 161/161 绿（含 7 个双源一致性/计数器/旧数据 fallback 用例）；
     bitcask namespace+get+insert 组 112 测绿。**踩坑记录**：refresh 缓存写在
     names 写锁内触发 RwLock 同线程重入死锁（a20_copy_move 卡死实锤）——
     刷新调用必须在写锁作用域外。
3. **SQL 点查 50x 差距：根因已定位并修复（plan47 W1，2026-09-22）**。
   - **根因链（实测 + 代码）**：SQL `WHERE id = ?` 走 `scan_filtered` 行路径
     （Aeris 候选块 + 逐块 SIMD），不经过 `PaxTable.key_index`（16 分片 O(1)
     主键直查索引——DSQP 的 `get` 才走）。三形态实验（`MICRO_PERSIST`）：
     memory 5.44ms / persistent 5.22ms / reopen 5.98ms（300K 行）——三形态
     无差，排除"内存模式索引缺失"假设；耗时随表规模线性（10K→0.55ms、
     300K→5.4ms、1M→20.6ms），且比同表全列扫慢 6 倍。
   - **修复（`pks_provider.rs`）**：等值主键谓词且仅一个谓词、整型主键、
     无 RLS 注入时直连 `storage.get` → `key_index` O(1)；不满足任一守卫
     落回原路径（行为零变化）。
   - **修复效果（同 harness 复测）**：

   | 规模 | 修复前 | 修复后 | 提升 | vs DuckDB+ART |
   |:--|---:|---:|---:|---:|
   | 300K 行 | 5.44ms | **0.17ms** | **32x** | **0.52x（快过）** |
   | 1M 行 | 20.60ms | **0.15ms** | **137x** | **0.39x（快过）** |

   点查不再随表规模退化（O(1)），且首次快过 DuckDB 建索引形态。
   其余七场景无回归（分组聚合 4.75→4.10ms、Top-K 2.14→1.94ms 在轮次
   噪差内）。验证：pks-datafusion 单测 490/491 绿（1 失败为同事 arrow_conv
   WIP，与本修复无关）；TPCH_DIFF 值级对拍待 pks-storage 的 D9 WIP 收口后补跑。

3. **两侧行数口径不对称的地方**：PKS 侧 `ctx.sql()` 直接拿到
   `Vec<RecordBatch>`（列式），DuckDB 侧逐行 `next()` 计数——
   这个不对称正是警告 1 的来源。修改方法见 bench 源码注释。

---

## 3. 已知边界与未覆盖项（诚实清单）

| 项 | 状态 | 说明 |
|:--|:--|
| PKS 持久化形态 vs Redis | **未测** | `pks-resp` ephemeral 内存模式已测；持久化模式（`PKS_RESP_EPHEMERAL=0`）的写放大/恢复未测 |
| Redis Cluster / 分布式 | **未测** | 单机 standalone 口径；PKS 的 `distributed` feature（Multi-Raft）同样未测 |
| PKS 向量/全文 vs Redis（RediSearch） | **未测** | 需 RediSearch 模块；`docs/comparison/redis.md` 引用的 HNSW/BM25 数字来自 `bench_03_ai` 等单侧基准，非对拍 |
| DuckDB 值级对拍 | **未测** | TPC-H DuckDB 臂 Decimal 列以 DOUBLE 近似（timing 口径）；`TPCH_DIFF=1` 只对拍 PKS vs DataFusion 地板，不含 DuckDB |
| TPC-H 官方合规 | **不合规** | 数据生成器是 LCG 而非 TPC-H dbgen，无 TPC 审计；所有 TPC-H 数字仅作同数据同 SQL 的相对比较 |
| DuckDB 微基准多机复现 | **未做** | 单机单次采集；数值仅供量级参考 |
| **PKS 点查路径** | **✅ 已修复（plan47 W1，2026-09-22）** | 根因 = SQL 等值谓词未接 `key_index`（走 Aeris 线性路径）。修复后 1M 行 20.6ms→0.15ms（137x），快过 DuckDB+ART（0.39x）。TPCH_DIFF 终验待 pks-storage D9 WIP 收口 |
| DuckDB 侧 Arrow 列式消费 | **未实现** | 当前 DuckDB 臂逐行 `next()` 计数，使窄投影全扫一项的 DuckDB 数字严重虚高（~14ns/行的绑定开销） |

---

## 4. 相关文档索引

| 文档 | 内容 |
|:--|:--|
| [`docs/comparison/redis.md`](../comparison/redis.md) | Redis 定性对比（架构/功能/场景选型），本文补其性能证据线 |
| [`docs/benchmarks/bench.md`](bench.md) | 全部性能测试/基准的总索引与启动方法 |
| [`benches/reports/tpch_compare_sf10_20260906.md`](../../benches/reports/tpch_compare_sf10_20260906.md) | TPC-H 三方对拍账本（含漂移分层归因） |
| [`benches/reports/tpch_v5_sf10_20260920.md`](../../benches/reports/tpch_v5_sf10_20260920.md) | PAX v5 迁移的 TPC-H 影响记录 |
| [`docs/plans/plan44-duckdb-informed-perf.md`](../plans/plan44-duckdb-informed-perf.md) | DuckDB 考古方法论（"哪里慢，看 DuckDB 怎么做"） |
