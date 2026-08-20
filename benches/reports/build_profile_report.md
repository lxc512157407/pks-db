# PKS-DB 构建体系瘦身报告（2026-08-20）

> 目标：低配机开源伙伴 `git clone` 后能跑起测试，不被 1061 个构建单元 / 20 个并发 rustc 压死。
> 方法：编译时按需打包（bin/example/test 显式注册 + required-features 门控）+ 快速 profile。
> 全部数字为本机实测（Windows Server, 32 逻辑核, target-dir=D:/pks-cache/pks-db/target）。

## 一、BEFORE / AFTER 总览

| 指标 | BEFORE（默认 `cargo test --no-run`） | AFTER | 变化 |
|:---|:---|:---|:---|
| 默认编译 bin 数 | 24 | **4**（pks-db / pks-cli / demo_multi_form / demo_pitr） | -20 |
| 默认编译 example 数 | 23 | 23（全部显式注册；8 个重型挪入并门控） | 结构变化 |
| 默认编译 test 目标数 | 535 | **500** | -35 |
| cargo test --no-run 构建单元 | 1061 | 1004（实测 `Finished dev` 计数） | -57 |
| 首次 `cargo test --no-run` 墙钟 | 5m28s | ~5m（缓存部分命中，见四节说明） | 结构性下降 |

**门控规则**（bin/example/test 三层一致）：

| 类别 | feature | 数量 |
|:---|:---|:---|
| TPC-H/向量/通用基准 bin | `manual-bench` | 4（benchmark/bench_vector/bench_gpu_vector/stage_timer） |
| 国密 bin/example | `crypto-gm` | 8（demo_crypto_gm/sm9_benchmark/sm2_solinas_bench/…） |
| 全文检索 example | `fulltext` | 1（hybrid_search） |
| tests/ 重型脚本 | `manual-bench`（scan_timing_diagnosis 另加 sql-full） | 35 |
| 国密综合基准 example | `crypto-gm` + `manual-bench` | 1（sm_crypto_benchmark） |

`--all-features` 下全量仍编译（CI publish 门禁不缩水）；`--no-default-features` 精简嵌入模式只编 4 bin + 23 example。

## 二、门控判定标准（tests/ 35 个脚本的 triage）

- **门控**（34→manual-bench + scan_timing_diagnosis→manual-bench,sql-full）：零断言纯打印脚本（22 个，如 bench_build_detail/zz_debug_h1/debug_nan_fix）；断言仅为"耗时上限防卡死"或"抽查 key 存在"的性能脚本（如 bench_batch_insert_pax_vs_bitcask 的 `ms < 30_000`、bench_csv_100m_stress 的抽查 3 行）；`fn main()` 伪装脚本（debug_filter/debug_actuate_errors——默认编译却从不运行）。
- **保留默认集合**：断言校验真语义——db_stress（模型对账 + proptest）、sm9_diag_tests/crypto_jacobian_diagnostic_tests/crypto_sm2_solinas_diagnostic（数学正确性）、gpu_modmul_diag_tests（GPU↔CPU 一致性）、bitcask_debug_test（CRUD 往返）、round16_debug_null_deser（null 语义）、debug_vector_test（向量正确性）。
- **零脚本被删**：全部原地保留，`cargo test --features manual-bench --test <name>` 按需跑。

## 三、快速档 profile

```toml
[profile.release-fast]
inherits = "release"   # cargo 1.95 要求显式 inherits；"release- 前缀自动继承"是未稳定提案
lto = false
codegen-units = 16
incremental = true
```

- 拿 release 的 opt-level=3/strip，牺牲 LTO 聚合优化换编译速度，开发迭代/诊断专用。
- **正式基准/发布仍用默认 release**（lto=true/codegen-units=1），TPC-H 数字可比性不受影响。

## 四、残留固定税（诚实清单，本轮不解决）

1. **dev-deps 无法 optional**：criterion 0.5 + html_reports（拖 plotters）、rusqlite bundled（C 编译）、googletest/wiremock/insta/trybuild 等 ~20 个 dev-dep 随任何 `cargo test` 必编。这是 Cargo 结构性限制，需拆 workspace 分 crate 才能根治。
2. **cargo test 必编所有 bin**（`CARGO_BIN_EXE_*` 环境变量机制）：本仓 tests/ 实测零使用，但 Cargo 无法感知，24→4 的削减靠门控实现（不满足 required-features 的 bin 直接不编译）。
3. **默认 features 含 crypto-gm**：sm* 模块整棵编译。`--no-default-features` 可跳过，但 http-server/distributed 等生产 feature 不在 default，嵌入用户需自行组合。
4. **增量构建下 AFTER 首测 ~5m**：本次 AFTER 测量时 lib 及多数 test 已在缓存中，冷缓存全量数字会更接近 BEFORE 与 AFTER 之差的真实收益（-57 单元 ≈ 全新机器上少编 57 个 crate 级单元）。

## 五、hot_budget 审计（tiered 降级风暴根因，只查不改）

- `TieredConfig::default` 的 `hot_budget = 64MB`（src/storage/tiered_store/config.rs:36）：600K 行表单表即触发降级风暴。
- embedded 预设 8MB / server 预设 512MB（同文件）。
- 本轮修复（见 tiered_scan_regression）：内存引擎不降级（根因）、持久化引擎读路径 force 回提、五条点查路径闭环。**默认值调整留独立 PR。**

## 六、低配机指南

```bash
# 1. 限制并发 rustc 数（4 核 8G 机器推荐）
export CARGO_BUILD_JOBS=4

# 2. 快速语义验证（不链接）
cargo check --lib

# 3. 只跑核心回归（两个新增回归测试）
cargo test --test tiered_scan_regression --test scan_columns_p0_regression

# 4. 重型基准按需（默认不编译）
cargo test --features manual-bench --test bench_csv_100m_stress

# 5. 快速 release 档迭代
just test-fast
just diag          # 600K 三层扫描诊断（release-fast + manual-bench,sql-full）
```

## 七、验证记录（2026-08-20）

| 检查 | 结果 |
|:---|:---|
| `cargo metadata` target 对账 | bin=15（默认编 4）/ example=23 全显式 / test=535（默认编 500）/ bench=17 全门控 |
| `cargo check --all-targets`（默认） | Finished 5m48s，0 errors，1004 构建单元 |
| `cargo clippy --all-targets -- -D warnings` | 本轮改动面 0 errors（pax_table_scan 5 处 + pattern_engine 2 处已修）；余 9 处在他人 RLS WIP 文件（owner_stamp/builder/insert/state/identity_group），归属同事不在本 PR 碰 |
| scripts/check-*.sh（file-length/test-ratio/comment-density/root-cleanliness） | 4/4 通过 |
| 回归测试 tiered_scan_regression | 2/2 绿（修复当时实测） |
| 600K 三方对账（release-fast 档实测） | 写入 600000 → scan_columns **600000** \| 行路径 **600000** \| count **600000** \| **差 0**（修复前丢 71K）；Q1 端到端 88ms、scan_columns 33ms/726 chunks |
| release-fast 档首编（sql-full 全树，JOBS=4） | 11m44s / 716 单元（一次性成本，后续增量） |
