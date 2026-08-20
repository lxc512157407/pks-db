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

不选 Update/Delete（spike 期降噪，后续加）；不选向量/图（feature 交叉先不碰）。

### 2.2 测量方式：用 #[ignore] bench_ 探针，不用 criterion

理由：
- benchmark.yml 已有 `cargo test --lib -- --ignored bench_` 的探针先例，零新基建
- criterion 对 8 格矩阵 + 基线管理在 CI 上噪声大（critcmp 基线在 fork PR 间不可靠）
- 探针模式：跑 N 次取中位数，断言吞吐 ≥ 阈值 × 基线，阈值先定 0.7×（宽松起步）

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

## 5. 实测记录（spike 执行后回填）

_待填_
