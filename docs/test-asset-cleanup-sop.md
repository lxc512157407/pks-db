# 测试资产清理 SOP（P1 差距：堆积资产治理）

> 来源：`docs/test-system-audit-20260928.md` 差距清单 P1 项。
> 配套脚本：`scripts/scan-test-assets.sh`（非破坏性扫描）。

## 1. 背景

测试规模快速膨胀后，仓库里出现三类"测试资产堆积"，尚无常态清理机制：

| 资产 | 现状 | 风险 |
|---|---|---|
| `tests/_eb_tmp_persistent_1..7/` | 7 个疑似临时目录（部分为空） | 噪声、误导、可能进编译集 |
| `tests/audit_archive/` | 110 个文件 / 1.6M，历史 bug 验证与审计归档 | 历史 repro 未收敛，维护负担 |
| `deepseek_audit/` | 37 批 / 20M，深度审核批次归档 | 批次结论已并入代码/文档后，仍占空间、干扰检索 |

与此同时，以下资产**是宝贵证据，必须保留**：
- `fuzz/artifacts/` 里真实 crash/oom 样本（证明 fuzz 真抓到过问题，是回归基线）
- `corpus/` 行业 SLT 语料（8143 文件，正确性门禁数据源）

## 2. 清理原则

1. **先报告、后确认**：任何删除前先跑 `scripts/scan-test-assets.sh` 列出，确认不影响仍在用的回归用例。
2. **不删在用的回归用例**：删除前 `grep` 目标文件名，确认无 CI job / 测试引用。
3. **收敛优先于删除**：历史 repro 若仍具回归价值，迁到 `corpus/pks-native` 或独立 `*_regression_tests.rs`；仅清纯噪声（空目录、已并入代码的批次）。
4. **空目录直接清**：`tests/_eb_tmp_persistent_*` 中确为空的，可直接 `rmdir`（低风险）。

## 3. 操作流程

```bash
# 1. 扫描现状
bash scripts/scan-test-assets.sh

# 2. 对候选项确认是否被引用（示例：某历史 repro 文件）
grep -rn "bug2_bug6_tests" tests/ .github/ 2>/dev/null

# 3. 确认无引用后清理空目录（低风险）
find tests -type d -name "_eb_tmp_persistent_*" -empty -delete

# 4. 历史批次归档（结论已并入代码后）：保留 docs/audit，压缩或移出编译集
#    deepseek_audit/ 不进日常 cargo 编译集，可直接保留为离线归档；
#    如需瘦身，zip 后删除原目录（保留 zip 在仓库外备份）。
```

## 4. 防复发

- 新增临时目录必须带 `.gitkeep` 说明或即时清理；CI 增加 `tests/` 子目录白名单检查（参照 `scripts/check-root-cleanliness.sh` 思路）。
- 审计批次结论落地后，批次目录在 PR 内即收敛，不长期堆积于工作树。
