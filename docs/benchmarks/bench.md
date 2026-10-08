# PKS-DB 性能测试与基准测试总览

> **目的**：统一说明项目内所有性能测试/基准测试的位置、内容和启动方法。
>
> **背景**：历史上部分性能基准被写成了 `#[test]`，导致 `cargo test --all-targets` 全量回归非常慢（数十分钟）。2026-06-22 整理：所有伪装成 `#[test]` 的性能基准统一加 `#[ignore]`，仅保留功能验证类测试在默认回归中运行。性能测试需要**手动触发**。

---

## 0. 快速决策树

```
我要做什么？
│
├─ 跑日常功能回归（快）
│   └─ cargo test --all-targets           # 默认跳过所有 #[ignore]
│
├─ 跑某个性能基准（慢）
│   ├─ tests/ 里的 perf 测试  → cargo test --release --test <name> -- --ignored
│   ├─ benches/ 里的 criterion → cargo bench --bench <name>
│   └─ 插件 dudect 时序检测   → 见 §3
│
└─ 验收 Plan 14（密码学安全）
    └─ cargo test --all-targets + 手动跑 ec_rcb fuzz（见 §2.2）
```

---

## 1. tests/ 目录：伪装成 `#[test]` 的性能基准（已 `#[ignore]`）

这些文件文件名带 `bench_*` / `perf_*` / `pax_scan_bench*`，内容用 `std::time::Instant` 测时但挂在 `#[test]` 下。现已全部加 `#[ignore = "...性能基准..."]`，默认 `cargo test` 自动跳过。

### 1.1 bench_03_ai.rs — AI 原生能力基准

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `test_benchmark_hnsw` | HNSW 向量索引构建 + kNN 查询延迟 | dim=64, 行数 1K / 5K / 10K |
| `test_benchmark_bm25` | BM25 全文索引构建 + 检索 | 文档数 1K / 5K / 10K |
| `test_benchmark_agent_memory` | Agent Memory 写入 + 召回 | 1000 条记忆 |

**启动方法**：
```bash
# 全部
cargo test --release --test bench_03_ai -- --ignored

# 单项
cargo test --release --test bench_03_ai test_benchmark_hnsw -- --ignored
```

### 1.2 bench_02_dsqp.rs — DSQP 协议层基准

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `test_benchmark_dsqp` | DSQP Insert/Select/Update/Delete 端到端延迟 | 5000 行 |

**启动方法**：
```bash
cargo test --release --test bench_02_dsqp -- --ignored
```

### 1.3 bench_04_pax.rs — PAX 列存引擎基准

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `test_benchmark_pax` | PAX 列存写入 + 全扫 + 投影扫 + 过滤扫 | 5000 行 |

**启动方法**：
```bash
cargo test --release --test bench_04_pax -- --ignored
```

### 1.4 bench_05_concurrent.rs — 并发与混合负载基准

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `test_benchmark_concurrent` | 多线程并发 Insert/Select 混合负载吞吐 | 10000 行，多线程 |

**启动方法**：
```bash
cargo test --release --test bench_05_concurrent -- --ignored
```

### 1.5 bench_verify.rs — 原 benchmark 真实性验证（15 个测试）

这组测试是为了**揭露原 `full_benchmark.rs` 没调 `create_table()` 的 bug**（所有操作都返回 TableNotFound 但被 `let _ = ...` 吞掉），重新用正确流程跑通 15 个场景：

| 测试函数 | 内容 |
|---------|------|
| `verify_benchmark_without_create_table` | Phase 1：复现原 benchmark（无 create_table）|
| `verify_insert_single` | 单条插入 |
| `verify_insert_batch_100` | 批量插入 100 条 |
| `verify_select_full_1k` | 全字段查询 1K 行 |
| `verify_select_filter_1k` | 过滤查询（age > 40）1K 行 |
| `verify_update` | 更新 |
| `verify_delete` | 删除 |
| `verify_upsert` | Upsert |
| `verify_aggregate_count_1k` | 聚合 COUNT 1K 行 |
| `verify_text_search_500` | BM25 全文检索 500 文档 |
| `verify_remember_recall` | Agent Memory 记忆 + 召回 |
| `verify_observe` | Observe 观察 |
| `verify_saga` | Saga 3 步事务 |
| `verify_pipeline` | Pipeline 3 步 |
| `verify_multi_iteration_timing` | 多次迭代测时（统计显著性）|

**启动方法**：
```bash
# 全部
cargo test --release --test bench_verify -- --ignored

# 单项
cargo test --release --test bench_verify verify_insert_batch_100 -- --ignored
```

### 1.6 quick_perf_test.rs — Bitcask 快速性能对比

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `test_performance_comparison` | Bitcask Insert/Select 吞吐对比 | 10000 行 |

**启动方法**：
```bash
cargo test --release --test quick_perf_test -- --ignored
```

### 1.7 pax_scan_bench_tests.rs / pax_scan_bench.rs — PAX 扫描对比

> ⚠️ 这两个文件是**重复实现**，内容几乎一致，建议后续合并（技术债）。

| 测试函数 | 测试内容 | 数据规模 |
|---------|---------|---------|
| `compare_scan_performance` | Bitcask（行式） vs PAX（列式）全扫/投影扫/过滤扫 | 10000 行 |

**启动方法**：
```bash
cargo test --release --test pax_scan_bench_tests -- --ignored
# 或
cargo test --release --test pax_scan_bench -- --ignored
```

---

## 2. src/ 目录：重量级 Fuzz 测试（已 `#[ignore]`）

### 2.1 为什么 src/ 里也有 `#[test]`

Rust 允许在模块内写 `#[cfg(test)] mod tests { #[test] fn ... }` 做单元测试。这类测试会被 `cargo test --lib` 拉起。绝大多数单元测试是毫秒级，但有少数是**千次级 fuzz 等价性验证**，耗时数百秒。

### 2.2 ec_rcb.rs — RCB vs Legacy 等价性 fuzz（Plan 14 S14.2）

| 文件 | 测试函数 | 内容 | 实测耗时 |
|------|---------|------|---------|
| [ec_rcb.rs](../../crates/pks-crypto/src/crypto/ec_rcb.rs) | `rcb_scalar_mul_matches_legacy_on_random_points` | 1024 个随机标量 × SM2 生成元 G，断言 RCB `scalar_mul` 与 legacy `ec_add_affine` 逐点完全相等 | ~382s（release） |

**重要性**：这是 Plan 14 S14.2 RCB 完备公式切换的**数学等价性保险**。日常回归不需要跑，但以下场景必须手动跑：
- 首次验收 Plan 14 S14.2
- 修改 `ec_rcb.rs` / `crates/pks-crypto/src/crypto/ec_rcb.rs` 的标量乘法路径后
- 怀疑 RCB 实现有回归

**启动方法**：
```bash
# 推荐 release 模式（debug 模式慢 10×）
cargo test --release --lib crypto::ec_rcb::tests::rcb_scalar_mul_matches_legacy_on_random_points -- --ignored
```

---

## 3. benches/ 目录：Criterion 正式基准（`cargo bench`）

这些是 Cargo.toml 显式声明的 `[[bench]]`，用 `criterion` 框架，产出 HTML 报告。`cargo test --all-targets` **不会**触发它们（因为 `harness = false` 或 `required-features`）。

### 3.1 Cargo.toml 声明

```toml
autobenches = false  # 禁止自动发现，只跑显式声明的

[[bench]]
name = "dsqp_benchmark"        # benches/dsqp_benchmark.rs
harness = false

[[bench]]
name = "optimization_benchmark"  # benches/optimization_benchmark.rs
harness = false

[[bench]]
name = "full_benchmark"          # benches/full_benchmark.rs
harness = false

[[bench]]
name = "pax_benchmark"           # benches/pax_fair_benchmark.rs（路径在 Cargo.toml 中指定）
path = "benches/pax_fair_benchmark.rs"
harness = false

[[bench]]
name = "pks_db_10w_benchmark"    # benches/pks_db_10w_benchmark.rs
harness = false
required-features = ["manual-bench"]  # 锁定：必须 --features manual-bench 才编译
```

### 3.2 各 bench 内容

| Bench 名 | 文件 | 内容 |
|---------|------|------|
| `dsqp_benchmark` | [benches/dsqp_benchmark.rs](../benches/dsqp_benchmark.rs) | Criterion 基准：DSQP Insert / Select / Filter / Sort / Aggregate |
| `optimization_benchmark` | [benches/optimization_benchmark.rs](../benches/optimization_benchmark.rs) | Phase 5-7 优化测：Snappy 压缩 / SM4-CBC 加密 / Field Index / Zone Map / Plan Cache / 存储策略 / 端到端 DSQP |
| `full_benchmark` | [benches/full_benchmark.rs](../benches/full_benchmark.rs) | 全量端到端：正确 create_table + 所有 DSQP 操作实测 |
| `pax_benchmark` | [benches/pax_fair_benchmark.rs](../benches/pax_fair_benchmark.rs) | PAX 后端公平基准（通过公开 DSQP 接口，不依赖已移除的 emdb）|
| `pks_db_10w_benchmark` | [benches/pks_db_10w_benchmark.rs](../benches/pks_db_10w_benchmark.rs) | 10 万行规模压力测试（需 `manual-bench` feature）|
| `duckdb_micro_bench` | [benches/duckdb_micro_bench.rs](../benches/duckdb_micro_bench.rs) | DuckDB 微操作对拍（点查/过滤/聚合/Top-K/范围扫/全扫；DuckDB 无索引与 ART 索引双形态，需 `duckdb-bench`）|

### 3.2.1 外部数据库对拍（plan47）

与外部引擎（Redis / DuckDB）的对比 harness。汇总报告见
[docs/benchmarks/external_comparison.md](external_comparison.md)。

| 组件 | 位置 | 内容 |
|:--|:--|:--|
| Redis 对拍编排器 | [scripts/bench_redis_compare.py](../../scripts/bench_redis_compare.py) | 四臂矩阵（PKS 协议面 / Redis 同客户端 / Redis 无税参照 / PKS 嵌入式），自动起服务、灌数、出 Markdown 报告 |
| RESP 同客户端基准 | [crates/pks-resp/examples/resp_compare_bench.rs](../../crates/pks-resp/examples/resp_compare_bench.rs) | 13 场景（PING/SET/GET/MSET/MGET/HSET/HGET/ZADD/ZRANGE/ZRANGEBYSCORE/INCR/LPUSH/LRANGE）× 吞吐/串行RTT × network/inproc/embedded 三形态 |
| DuckDB 微基准 | [benches/duckdb_micro_bench.rs](../benches/duckdb_micro_bench.rs) | 单表 8 场景对拍，见 §3.2 |

```bash
# Redis 四臂（自动编译 + 起服务 + 出报告）
python scripts/bench_redis_compare.py

# 复用已编译二进制（连续多轮）
python scripts/bench_redis_compare.py \
  --pks-bin D:/pks-cache/pks-db/target/release/pks-resp-server.exe \
  --bench-bin target-resp-compare/release/examples/resp_compare_bench.exe

# 只跑 Redis 无税参照臂（不碰 cargo）
python scripts/bench_redis_compare.py --arms C --no-build

# 换报告格式 / 补标注（不重测）
python scripts/bench_redis_compare.py --from-log benches/reports/redis_compare_<stamp>.log

# DuckDB 微基准（bundled C++ 编译较重）
cargo bench --features manual-bench,sql-full,duckdb-bench --bench duckdb_micro_bench -- --nocapture
```

> ⚠️ **目标目录**：本仓库 `.cargo/config.toml` 把 `target-dir` 指向
> `D:/pks-cache/pks-db/target`（不在仓库内）。找编译产物时别在
> `F:/datachain/pks-db/target/` 翻。

### 3.3 启动方法

```bash
# 单个 bench（criterion 默认会用 sample_size=100 多轮统计）
cargo bench --bench dsqp_benchmark

# 全部正式 bench（不含 manual-bench）
cargo bench

# 10 万行压力测试（必须显式启用 feature）
cargo bench --features manual-bench --bench pks_db_10w_benchmark

# 保存 HTML 报告（criterion 自动生成 target/criterion/<name>/report/index.html）
# 直接打开：
#   Windows: start target/criterion/dsqp_benchmark/report/index.html
```

### 3.4 benches/ 里未显式声明的文件（被 `autobenches = false` 屏蔽）

以下文件存在于 `benches/` 但**没有**在 Cargo.toml 显式声明，`cargo bench` **不会**触发它们。它们属于历史遗留或开发期临时脚本：

- `benches/row_cache_benchmark.rs`
- `benches/million_standalone.rs`
- `benches/million_row_benchmark.rs`
- `benches/performance_benchmark.rs`
- `benches/pax_benchmark.rs`（注意与 `pax_fair_benchmark.rs` 不是同一个）
- `benches/engine_benchmark.rs`
- `benches/db_comparison.rs`
- `benches/comprehensive_benchmark.rs`
- `benches/comparative_benchmark.rs`
- `benches/benchmark_1m.rs`

要运行这些，需要手动 `cargo run --release --example ...` 或在 Cargo.toml 追加 `[[bench]]` 声明。建议后续清理（技术债）。

---

## 4. plugins/sec-xinchuang/benches/：dudect 时序泄露检测（Plan 14 S14.5）

这是 Plan 14 P0 安全红线的**时序侧信道 CI 门禁**，用 Welch t-test 检测密码学原语是否常量时间（`|tau| < 0.20`）。

### 4.1 bench 文件

| 文件 | 被测函数 | 当前状态 |
|------|---------|---------|
| [dudect_common.rs](../plugins/sec-xinchuang/benches/dudect_common.rs) | 共享工具：Welford 在线统计 + Welch t-test + Cohen's d + LCG 交织采样 | — |
| [sm4_timing.rs](../plugins/sec-xinchuang/benches/sm4_timing.rs) | `Sm4Cipher::encrypt_block`（覆盖 S-box bitsliced 完整路径）| ✅ PASS |
| [sm2_timing.rs](../plugins/sec-xinchuang/benches/sm2_timing.rs) | `Sm2Curve::add` + `Sm2Curve::scalar_mul` + `Sm3Hash::hash` | ✅ PASS（2026-06-22：`Fp::inv` 接入 safegcd 后全 PASS，scalar_mul 从 0.72→0.0150） |
| [sm2_sign_timing.rs](../plugins/sec-xinchuang/benches/sm2_sign_timing.rs) | `Sm2Signature::sign`（hedged nonce 路径）| ✅ PASS |

### 4.2 启动方法

```bash
# 本地快速 smoke（1000 样本，几秒）
DUDECT_SAMPLES=1000 cargo bench --manifest-path plugins/sec-xinchuang/Cargo.toml --bench sm4_timing
DUDECT_SAMPLES=1000 cargo bench --manifest-path plugins/sec-xinchuang/Cargo.toml --bench sm2_timing
DUDECT_SAMPLES=1000 cargo bench --manifest-path plugins/sec-xinchuang/Cargo.toml --bench sm2_sign_timing

# 正式 CI 模式（10 万样本，~分钟级）
cargo bench --manifest-path plugins/sec-xinchuang/Cargo.toml --bench sm4_timing -- --sample-size 100000
```

### 4.3 justfile 集成本地预检

项目 `justfile` 已封装常用命令（铁律 18）：

```bash
just dudect         # 跑所有 dudect（smoke 模式）
just dudect-fast    # 极速 smoke（1000 样本）
just dudect-sm4     # 仅 SM4
just dudect-sm2     # 仅 SM2 点运算
just dudect-sign    # 仅 SM2 签名
```

### 4.4 CI 自动化

`.github/workflows/ci.yml` 的 `dudect-timing` job 会自动在 Ubuntu runner 上跑，artifact 保留 90 天。本地复现 CI 行为：

```bash
bash scripts/run-dudect.sh
python3 scripts/parse_dudect.py <report.txt> --threshold 0.20
```

---

## 5. 已 `#[ignore]` 的非性能测试（参考）

这些不是因为慢，而是因为**依赖外部环境**或**已知 bug**：

| 文件 | 原因 |
|------|------|
| `tests/gpu_pipelined_tests.rs`（7 个）| 需要 Vulkan + NVIDIA GPU |
| `tests/gpu_diag.rs`（8 个）| 同上 |
| `tests/round1_sm3_tests.rs`（2 个）| GPU SM3 batch hash 双 padding bug |
| `tests/plan0_crud_coverage_tests.rs`（1 个）| filter.rs `$not` Object 解析 bug |

**启动方法**：
```bash
# GPU 测试（本机有 NVIDIA 显卡时）
cargo test --test gpu_pipelined_tests -- --ignored

# 所有 ignored 测试（包括性能 + GPU + 已知 bug，慎用）
cargo test --all-targets -- --ignored
```

---

## 6. 常用场景速查

### 6.1 日常开发回归（最快）

```bash
cargo test --all-targets
```
跳过所有 `#[ignore]`，仅跑功能正确性验证。预期：<5 分钟。

### 6.2 发版前完整验证

```bash
# Step 1：功能回归
cargo test --all-targets

# Step 2：所有性能 bench（ Criterion）
cargo bench

# Step 3：Plan 14 密码学安全（dudect + fuzz）
cargo test --release --lib crypto::ec_rcb::tests::rcb_scalar_mul_matches_legacy_on_random_points -- --ignored
just dudect
```

### 6.3 Plan 14 验收专用

```bash
# KAT 全套（功能正确性）
cargo test --test sm4_kat_tests --test sm2_kat_tests --test sm3_kat_tests --test hmac_kat_tests --test kdf_kat_tests

# RCB 等价性 fuzz（必须手动跑）
cargo test --release --lib crypto::ec_rcb::tests::rcb_scalar_mul_matches_legacy_on_random_points -- --ignored

# safegcd 等价性（这个不是 fuzz，快，默认会跑）
cargo test --test safegcd_tests

# dudect 时序门禁
just dudect
```

### 6.4 排查"测试为什么这么慢"

```bash
# 列出所有测试及其属性
cargo test --all-targets -- --list 2>&1 | grep -E "test$|benchmark$"

# 看哪些是 ignored
cargo test --all-targets -- --list 2>&1 | grep -i ignore
```

---

## 7. 维护规则

1. **新增性能测试时**：必须加 `#[ignore = "性能基准：...详见 docs/bench.md"]`，绝不能让 `cargo test --all-targets` 变慢。
2. **新增 `[[bench]]`**：必须 `harness = false` 并在本文件登记。
3. **重型 fuzz（≥1000 次迭代或预期 ≥30s）**：无论在 `src/` 还是 `tests/`，必须 `#[ignore]`。
4. **本文件同步**：任何性能测试的新增/删除/重命名，必须同步更新本文件。
5. **`pax_scan_bench.rs` 和 `pax_scan_bench_tests.rs` 重复**：后续清理时合并为单一文件。

---

## 附录 A：完整修改历史

| 日期 | 变更 |
|------|------|
| 2026-06-21 | Plan 14 v2.0 引入 dudect bench + ec_rcb fuzz（当时未 ignore）|
| 2026-06-22 | 全面整理：8 个 `tests/bench_*.rs` / `quick_perf_test.rs` / `pax_scan_bench*.rs` 共 24 个测试加 `#[ignore]`；`ec_rcb.rs` 1024 点 fuzz 加 `#[ignore]`；创建本文件 |
| 2026-06-22 | **Plan 14 S14.5 闭环**：`Fp::inv()` 接入 safegcd（消除 Fermat 非常量时间模逆）+ `Fp::neg()` 常量时间化；dudect `sm2_scalar_mul` 从 \|tau\|=0.72 降至 **0.0150**（PASS）；SM2 KAT 7/7 + safegcd 6/6 + SM4 KAT 9/9 回归通过 |
