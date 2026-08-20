# P1-1 双构建（双引擎）性能回归 Spike 设计

> 状态：设计稿（2026-08-20）。目标：回答"写路径在两种引擎形态下是否有静默回归"
> 并给出最小可落地的 CI 门禁方案。本文档不改动任何生产代码。

## 1. 问题陈述

现有性能 CI（benchmark.yml）覆盖的是 **PaxBackend 单引擎形态**：
- `performance-regression` job 只跑 `arc_str_vs_string` + `sm3_sm4_optimization`（微基准，与引擎无关）
- `professional-bench` 跑 criterion 全量，但 bench 目标几乎全部走 `PksDb::open_memory()`（engine="pax"）
- `tpch_bench.rs:1368` 注释亲承：`open_memory()` 历史默认 bitcask 时的基准数字全作废

**缺口**：同一 DSQP 写管道（Insert/Upsert/Delete/scan）在 bitcask 行存形态下
没有任何回归门禁。存储层按语义分两个产品面（PAX 列存 / bitcask 行缓冲），
性能回归可能在其中一个面静默发生（先例：tiered store 600K 丢 71K 行就是
只测单路径的教训，见 build_profile_report.md）。

## 2. Spike 范围（1~2 天工作量）

### 2.1 选 4 个代表操作 × 2 引擎 = 8 格矩阵

| 操作 | 选它 because |
|:---|:---|
| Insert 单条 | 最热写路径，PK 索引 + 行缓冲成本 |
| BulkInsert 1000 条 | 攒批路径（PAX 旋转 vs bitcask 追加） |
| Select pk= | 点查（try_pk_lookup 在两引擎的短路差异） |
| Select 全表 scan | 读放大差异的主暴露面 |

Update/Delete 原计划 spike 期降噪排除，2026-08-21 已补入（矩阵 8→12 格）；
不选向量/图（feature 交叉先不碰）。

### 2.2 测量方式：用 #[ignore] bench_ 探针，不用 criterion

理由：
- benchmark.yml 已有 `cargo test --lib -- --ignored bench_` 的探针先例，零新基建
- criterion 对 8 格矩阵 + 基线管理在 CI 上噪声大（critcmp 基线在 fork PR 间不可靠）
- 探针模式：跑 N 轮取各轮最优（best-of-N；中位数在后台负载下背靠背波动实测 ±35%，
  best-of 收敛到无干扰能力，抗假阳性），断言吞吐 ≥ 阈值 × 基线，阈值先定 0.7×（宽松起步）

### 2.3 基线存储

`benches/reports/dual_engine_baseline.json`：每格记 {ops_per_sec, 采样数,
机器标识}。GitHub runner 硬件不均匀 → 首版只在 **self-hosted 或固定 label
runner** 上跑才有意义；纯 GitHub-hosted 则降级为"趋势记录不阻断"。

## 3. 落地形态（spike 验收产物）

1. `benches/dual_engine_probe.rs`（或 lib 内 `bench_` 前缀测试）：8 格矩阵探针
2. 基线 JSON + 更新脚本（`just bench-baseline-update`）
3. benchmark.yml 加一个 job：spike 期 `continue-on-error: true` 只出报告
4. 报告追加到本文件 §5（跑一次真实对比，填实测数字）

## 4. 已知风险

- bitcask 后端在测试里的构造方式与生产配置可能有差（open_memory 默认 pax，
  需显式 `PksDbBuilder::memory().engine("bitcask")` 或等价 API——spike 第一步
  就是核验这条构造路径在当前 builder 上成立）
- Windows 本地与 Linux CI 数字不可比，基线必须分平台记

## 5. 实测记录（2026-08-21，windows_x86_64，release-fast 档）

探针：`src/engine/dual_engine_probe_tests.rs`（`cargo test --lib --profile release-fast
-- --ignored bench_dual --test-threads=1 --nocapture`），7 轮取最优（best-of-7）。
基线固化在 `dual_engine_baseline.json`（同目录），断言阈值 0.7×。

| 格 | pax (ops/s) | bitcask (ops/s) | 比值 |
|:---|---:|---:|---:|
| 单条 Insert | 2,318 | 37,973 | bitcask **16.4×** |
| BulkInsert 1000/批 | 18,003 | 123,581 | bitcask **6.9×** |
| pk 点查 | 1,100,110 | 1,104,484 | 持平（±0.4%） |
| 全表 scan (10K 行) | 16,846,503 | 16,625,104 | pax 1.01× |
| Update (pk 定位) | 15,374 | 69,879 | bitcask **4.5×** |
| Delete (pk 定位) | 54,433 | 64,488 | bitcask 1.18× |

**读出的事实**（与架构定位一致，作回归参照锚点）：

- 写路径差距是结构性的：单条写 bitcask 快一个数量级（LSM 追加 vs PAX 行→列旋转），
  攒批后差距收窄到 5.8×（批内均摊旋转成本）。PaxTable 的正确用法是攒批写
  （与"批量≥8192 直接列写"的写模型结论互证，见 architecture.md 写模型节）。
- 读路径两引擎数量级相同：点查 pax 略优（列存 PK 索引短路），全表 scan 基本持平。
  **bitcask scan 16M rows/s 说明其行缓冲在内存命中场景并无读放大惩罚。**
- **Update 差距 4.5×** 介于单条写与批写之间（读-定位 + 重写两段成本），符合结构预期。
- **Delete 格 pax 反常接近 bitcask（1.18×）**：pax 的删除走 GSI 反注册 +
  tombstone 标记路径（不走列重写），bitcask 走追加墓碑记录——两引擎删除都
  是"标记"而非"搬数据"，成本结构天然接近。这条作为后续防回归的锚点：
  若 delete_pax 掉到与 insert_pax 同量级（~2K），说明删除退化成了搬列。
- 由此给出防回归不对称阈值建议：insert/bulk 格保护的是两引擎各自的既有量级
  （回归 = 掉一个数量级），pk/scan 格噪声小可收紧到 0.8×（后续调 ASSERT_RATIO）。

**运行成本**：8 格全矩阵 release-fast 档 ~25s（dev 档 31s），CI 可接受；
探针正确性断言（点查 1 行 / scan 全行数）顺带覆盖了两引擎装载路径的行数守恒。

**噪声治理实录**（2026-08-21，供后续探针复用）：首版中位数统计在背靠背两次
运行中写路径格波动 ±35%（开发机后台负载），直接触发 2 格假阳性回归。切
best-of-7 后同一台机器 8/8 全绿且读路径格波动 <1.5%。附带教训：release-fast
开 `incremental=true`，进程硬崩溃（本次为 bash 页面文件耗尽 error 1455）会留
下不一致增量对象 → LNK2019 假象；修法 = 删 `release-fast/incremental/` +
对应 pks_db-<hash> 产物重链（勿清整个 target）。

## 6. 状态

- [x] 探针落地（src/engine/dual_engine_probe_tests.rs，12 格 #[ignore]，
      含 2026-08-21 补入的 Update/Delete 格）
- [x] 基线 JSON（windows_x86_64 全 12 格）
- [x] benchmark.yml `dual-engine-probe` job（advisory：continue-on-error，单线程）
- [x] benchmark.yml 补 master 触发分支（deea234c，修既有盲区：该 workflow
      此前只在每月 cron 跑，push 从未触发）
- [ ] CI 首跑后回填 linux_x86_64 段；数字稳定后摘 continue-on-error 转阻断
