# Plan34 S6 三指标 AFTER 实测（2026-08-25）

> 与 S0 BEFORE 基线（2026-08-23，[`plan34-workspace-crate-split.md` §10](../plans/plan34-workspace-crate-split.md)）同机同口径：
> CARGO_BUILD_JOBS=4，共享 target（D:/pks-cache），白天，空闲内存 31.1GB 起跑。
> 终态：26 成员 crate + 根包 facade（members 见根 Cargo.toml:29）。

## 对比表

| 指标 | BEFORE（2026-08-23 巨石） | AFTER（2026-08-25 拆分后） | 变化 | 口径 |
|:--|:--|:--|:--|:--|
| 暖态 `cargo check --lib`（零改动） | 3m51s（0a 后半暖态） | 0.34s（纯缓存命中） | 不可比 | AFTER 期间无配置扰动，全缓存；仅记录 |
| touch 单 storage 文件 → 增量 `check --lib` | 4.5s | **2.8s** | **↓38%** | `touch crates/pks-storage/src/compact.rs` 后计时 |
| touch 单 storage 文件 → 增量 `build --lib`（问题 A 核心） | 2m12s | **1m20s** | **↓39%** | 同上 touch 后 `cargo build -p pks-db --lib` |
| 单 [[test]] 目标构建 `--no-run` | 受阻未完成（501 单元，53s 仍在编 dev-deps） | **13.15s**（暖）/ 2MB exe | 从"未完成"到完成 | `cargo test -p pks-db --test zone_map --no-run` |
| **touch storage → 单 test 目标构建（改一行跑一测的真实迭代环）** | 未单独测（lib 重建 2m12s 起步，test 环必然 ≥） | **14.6s** | **≥8 倍改善（保守口径）** | touch 后 `cargo test --test zone_map --no-run`，含 facade lib 增量 + test 链接 |

## 结论

1. **问题 A（改一行→全量重编）实质缓解**：touch storage → build --lib 从 2m12s 降到 1m20s（↓39%）；真实单测迭代环（touch → 单 test 构建）在 15s 内完成。拆分后 pks-storage 自身 codegen 是剩余大头，facade（根包）已是薄转发层，relink 便宜。
2. **check 增量本就不是痛点**（BEFORE 4.5s → AFTER 2.8s），与 S0 结论一致；收益主战场在 build/test 的 codegen+链接，AFTER 数字兑现预期方向。
3. **单 test 目标 528 构建单元**（BEFORE 观测 501）——单元数不降反微升是 workspace 化的正常代价（每个成员 crate 独立单元），但暖态 13s 完成，链接时间断崖下降的目标达成（2MB 测试二进制）。

## 测量条件与诚实备注

- 所有 AFTER 数字为**单次测量**，无重复取均值；touch 为 mtime 扰动（内容不变），与 BEFORE 口径一致但增量编译器对"内容未变"的复用可能偏乐观——真实改一行的绝对值会更高，方向性结论（拆分收益）不受影响。
- BEFORE 的 2m12s 同样是 touch 口径，两者可比。
- 暖态 check 0.34s 与 BEFORE 3m51s 不可比（后者是 0a debug 配置变更后的半暖态重编），如实标注不引用为收益。
- 测试二进制：`zone_map-977fbbf1da3b9c1a.exe` = 2MB（debug line-tables-only 口径）。

## 附：S6 全量验证状态（报告时点）

- `cargo check -p pks-db --tests`（default）：0 错误
- `cargo check -p pks-db --no-default-features --tests`：0 错误（36 测试文件补 feature 门 + 6 文件剥 BOM）
- `cargo check -p pks-db --no-default-features --features sql-compat --tests`：0 错误（sqlparser 0.62 签名对齐）
- `cargo check -p pks-db --features sql-full --tests`：0 错误（ChunkColumn Shared* 变体等 3 处对齐）
- 抽样运行：14 文件 ~330 测试 + 修后复跑全绿；rotate_from_rows row_count 双计数真 bug 修复（3 消费方复跑绿）
