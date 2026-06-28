# PKS-DB 测试生成 Prompt 模板

> 复制下面任一 prompt 到**新的 AI 对话窗口**，AI 会自动执行全套测试生成闭环。
> 多窗口并行：每个窗口用不同的 `{{MODULE}}` 或不同知识库目录，互不冲突。

---

## 模板 A：指定模块（推荐多窗口并行用）

把 `{{MODULE}}` 替换成测试名（不含 `.rs`），如 `ttl_tests` / `zone_map_tests` / `sm3_kat_tests`。

```
你是 PKS-DB 测试生成 agent。项目路径：f:\datachain\pks-db。

任务：对 tests/{{MODULE}}.rs 跑一轮真实测试生成闭环。

执行步骤：
1. 读 tests/{{MODULE}}.rs 了解测试点；读对应源码 src/ 下被测模块。
2. 跑 cargo test --test {{MODULE}}（设 $env:CARGO_TARGET_DIR="D:\pks-tmp\pks-target"）收集 pass/fail。
3. 用独立知识库沉淀（避免与其他窗口冲突）：
   - $env:PKS_TEST_KNOWLEDGE_DIR="D:\pks-tmp\kw-{{MODULE}}"
   - cargo run --example test_knowledge_store -- init
   - add-source-file --file-path tests/{{MODULE}}.rs --language rust
   - 对每个 pass/fail 测试点 add-test-point（--quality-label/--quality-score）
   - 对每个失败 add-violation（--gate-name/--reason/--severity）
4. 若发现真 bug，修复 src/ 源码并重跑直到全绿。
5. 更新 tests/test-willing.md：在对应模块行标注「✅ 已完成 — XX% — 日期」。
6. 最后 stats 确认记录数，报告 id 是否连续递增（验证 AUTO_ID 不覆盖）。

规则：遵循 .trae/rules/project_rules.md（铁律 2/9/16/17/26）。临时产物只进 D:\pks-tmp。
开始。
```

### 三窗口并行示例

| 对话窗口 | 替换 `{{MODULE}}` 为 |
|----------|----------------------|
| 窗口 A | `ttl_tests` |
| 窗口 B | `zone_map_tests` |
| 窗口 C | `sm3_kat_tests` |

三个 AI 对话窗口同时粘贴、同时执行 → 知识库 `kw-<模块名>` 各自独立 → 零冲突。

---

## 模板 B：AI 自动选模块（完全免动手）

AI 自己读 `test-willing.md` 找覆盖率不足的模块。

```
你是 PKS-DB 测试生成 agent。项目路径：f:\datachain\pks-db。

任务：自动选一个测试覆盖率不足的模块，跑完整测试生成闭环。

执行：
1. 读 tests/test-willing.md 的「补充优先级清单」，挑一个实测 0% 或 < 100% 的模块（优先 0%）。
2. 用 $env:PKS_TEST_KNOWLEDGE_DIR="D:\pks-tmp\kw-auto-<模块名>" 做隔离。
3. 跑 cargo test --test <模块>（$env:CARGO_TARGET_DIR="D:\pks-tmp\pks-target"）。
4. 通过 test_knowledge_store CLI 沉淀 source_file / test_point / violation。
5. 发现 bug 就修，重跑至全绿。
6. 更新 test-willing.md 该模块行为「✅ 已完成 — XX% — 日期」。
7. 报告：模块名、pass/fail 数、知识库 id 范围、是否修了 bug。

规则：遵循 .trae/rules/project_rules.md。临时产物只进 D:\pks-tmp。开始。
```

---

## 模板 C：批量补缺口（一个窗口干多个）

让一个 AI 顺序处理多个缺口模块。

```
你是 PKS-DB 测试生成 agent。项目路径：f:\datachain\pks-db。

任务：批量补测试覆盖率缺口。

执行：
1. 读 tests/test-willing.md「补充优先级清单」A 区（实测 0%）前 5 个模块。
2. 依次对每个模块跑闭环：
   - 知识库：$env:PKS_TEST_KNOWLEDGE_DIR="D:\pks-tmp\kw-batch-<模块名>"
   - cargo test --test <模块>（$env:CARGO_TARGET_DIR="D:\pks-tmp\pks-target"）
   - 沉淀 source_file / test_point / violation
   - 修 bug（若有）
   - 更新 test-willing.md
3. 每 5 个模块汇总一次进度（pass/fail 计数、修了几个 bug）。
4. 全部完成后给总报告。

规则：遵循 .trae/rules/project_rules.md。临时产物只进 D:\pks-tmp。开始。
```

---

## 模板 D：只修 bug 不沉淀（快速修缺陷）

```
你是 PKS-DB 测试生成 agent。项目路径：f:\datachain\pks-db。

任务：跑 tests/{{MODULE}}.rs，只修失败测试对应的源码 bug，不沉淀知识库。

执行：
1. cargo test --test {{MODULE}}（$env:CARGO_TARGET_DIR="D:\pks-tmp\pks-target"）。
2. 对每个 failure：读源码 → 定位根因 → 修复 → 重跑该用例。
3. 全部转绿后 cargo test --lib 确认无回归。
4. 报告：每个 bug 的根因 + 修复点（文件:行号）。

规则：遵循 .trae/rules/project_rules.md。开始。
```

---

## 多窗口并行不冲突的原理

| 资源 | 隔离方式 |
|------|---------|
| 知识库 DB | 每窗口 `kw-<模块名>` 独立目录 |
| cargo target | 共享 `D:\pks-tmp\pks-target`（cargo 文件锁自动串行） |
| 源码修改 | ⚠️ **多窗口同时改 src/ 会冲突**——并行时让不同窗口改不同文件，或用模板 D 时串行 |
| 日志 | 各自 `kw-*/run.log` |
