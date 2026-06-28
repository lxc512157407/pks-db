---
name: "mutation-testing-runner"
description: "运行 cargo-mutants 验证测试真能抓 bug。当用户提到 mutation testing、变异测试、cargo-mutants、survived mutant、测试有效性验证、假测试暴露、mutants 报告解读时触发。本技能消费 test-quality-hardening 加固后的模块，发现存活变异后通过 inject 回写新任务形成闭环。"
---

# Mutation Testing Runner 技能

> **定位**：测试质量的终极裁判。覆盖率告诉你"代码被执行过"，mutation testing 告诉你"测试真能抓 bug 吗"。
> **前置工具**：cargo-mutants 27.1.0（已安装）
> **闭环角色**：消费 [test-quality-hardening](../test-quality-hardening/SKILL.md) 加固完成的模块 → 发现存活变异 → 通过 [coverage-task-ops.ps1](../../../scripts/coverage-task-ops.ps1) inject 回写新任务 → 触发再次加固

---

## 0. 与测试系统的呼应关系

```
[覆盖率补充]                          [质量加固]                      [变异验证] ← 本技能
coverage-task-ops    →    test-quality-hardening    →    mutation-testing-runner
claim A/B/C/D 任务        7步加固                      跑 cargo-mutants
                          complete(result="加固...")   发现 survived mutant
                                                       ↓
                                          [回写新任务]
                                          inject -Tier M -Path ... -Reason "survived: ..."
                                                       ↓
                                          test-quality-hardening 重新认领 M 档任务
                                                       ↓
                                                    闭环
```

**输入**：status 查询中 `tier in (A,B,C,D)` 且 `status=done` 的模块（即已加固的）
**输出**：通过 inject 把存活变异注入为 tier=M 任务，被 claim 优先级最高（M > F > R > A > B > C > D）

---

## 1. 前置确认

```powershell
# 确认 cargo-mutants 可用
cargo mutants --version
# 预期：cargo-mutants 27.x.x
```

若不可用，停止并提示用户安装：`cargo install cargo-mutants`

**禁止**：本技能不负责安装工具（铁律：库/工具由用户手动装）

---

## 2. 执行流程

### 步骤 1：筛选待验证模块

从锁文件读取已加固完成的模块（status=done 且 tier 在 A/B/C/D）：

```powershell
$status = powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 -Action status | ConvertFrom-Json
# 已完成的 A/B/C/D 任务是 mutation testing 的输入
$doneCount = $status.done
Write-Output "已完成模块数：$doneCount（这些是 mutation testing 的候选）"
```

**策略**：优先验证密码学模块（crypto/）、解析器（protocol/filter, protocol/validate）、核心数据结构（storage/field_index）。这些是 bug 代价最高的模块。

### 步骤 2：对单个模块跑 mutation testing

**关键经验（2026-06-28 首轮实跑验证）**：当工作区有未提交改动导致部分测试失败时，用 `-- --test <test_name>` 限制 baseline 测试范围，避开失败模块：

```powershell
cd F:\datachain\pks-db

# 方案 A：限制测试范围（推荐，避开 baseline 失败）
cargo mutants --file src/config/merge.rs -j 2 --timeout 60 -- --test config_merge_tests

# 方案 B：跳过 baseline 检查（有风险，仅在无法限制范围时用）
cargo mutants --file src/config/merge.rs -j 2 --timeout 60 --baseline skip

# 方案 C：干净环境跑（git stash 后跑，跑完 pop）
# 参数说明：
#   --file <path>     只变异指定文件
#   --in-place        在源码原地变异（配合 git checkout 恢复）
#   -j 4              4 并发（根据 CPU 调整）
#   --timeout 60      单个变异体最长 60 秒（超时视为 caught）
```

**输出解读**：
```
mutations.outcome:
  caught    = 45   # 测试抓住了变异（好）
  missed    = 3    # 变异没被测试发现（坏！存活变异）
  timeout   = 1    # 变异导致超时（通常算 caught）
  unviable  = 2    # 变异后编译不过（中性，不算 caught 也不算 missed）
```

**mutation score** = caught / (caught + missed)。目标：≥ 90%（顶级项目标准）。

### 步骤 3：处理存活变异（missed）

每个 missed mutant 都是一个"测试盲点"。读取 mutants.out（JSON 格式）：

```powershell
# 生成 JSON 报告
cargo mutants --file src/protocol/filter.rs --in-place -j 4 -j json > D:\pks-tmp\mutants-filter.json

# 解析存活变异（PowerShell）
$report = Get-Content D:\pks-tmp\mutants-filter.json -Raw | ConvertFrom-Json
$survived = $report.mutants | Where-Object { $_.outcome -eq 'MissedMutant' }
foreach ($m in $survived) {
    Write-Output "SURVIVED: $($m.file):$($m.line) $($m.change)"
}
```

### 步骤 4：把存活变异注入为新任务

对每个 survived mutant，调用 inject 创建 tier=M 任务：

```powershell
# 示例：filter.rs 有存活变异
powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
  -Action inject `
  -AgentId 'mutants-runner' `
  -InjectTier 'M' `
  -InjectPath 'src/protocol/filter.rs' `
  -InjectReason "survived mutant: L142 `">=` 改为 `>`，测试未捕获"
```

**inject 会自动去重**：同 path + reason 的未完成任务不会重复注入。

### 步骤 5：恢复源码

```powershell
# 关键！mutation testing 会修改源码，必须恢复
cd F:\datachain\pks-db
git checkout -- .
# 验证恢复干净
git status --short
# 预期：无输出（工作区干净）
```

**禁止**：不恢复源码就提交，会污染仓库。每次跑完必须 `git checkout`。

---

## 3. 优先级矩阵

按模块类型决定 mutation testing 投入：

| 模块类型 | 优先级 | 原因 | 建议时长 |
|---------|--------|------|---------|
| crypto/* | P0 | 密码学 bug 代价最高，KAT 必须抓所有变异 | 全面跑 |
| protocol/filter, validate | P0 | 解析器是攻击面入口 | 全面跑 |
| storage/field_index, core | P1 | 数据完整性 | 全面跑 |
| config/* | P2 | 逻辑简单，变异少 | 抽样 |
| ffi/* | P3 | 薄包装，变异不显著 | 跳过 |

---

## 4. mutation score 分级标准

| score | 评级 | 含义 | 动作 |
|-------|------|------|------|
| ≥ 95% | A+ | 顶级开源水平 | 无需动作 |
| 90-95% | A | 成熟项目水平 | 针对性补存活的 |
| 80-90% | B | 合格但需提升 | 补存活变异对应测试 |
| 70-80% | C | 需改进 | 系统性加固 |
| < 70% | D | 不可接受 | 触发 test-quality-hardening 全面加固 |

**对标**：RustCrypto / ring 的密码学模块 mutation score 通常 ≥ 95%。

---

## 5. 批量执行模板（可复制）

对一批已加固模块批量跑 mutation testing 并自动注入任务：

```powershell
# 候选模块列表（按优先级）
$targets = @(
    'src/crypto/big_int/u256.rs',
    'src/protocol/filter.rs',
    'src/protocol/validate.rs',
    'src/storage/field_index/bitmap.rs',
    'src/config/merge.rs'
)

cd F:\datachain\pks-db
$agentId = 'mutants-batch'
$totalSurvived = 0

foreach ($path in $targets) {
    Write-Output "=== Mutation testing: $path ==="

    # 跑变异（60 秒超时，4 并发）
    $result = cargo mutants --file $path --in-place -j 4 --timeout 60 2>&1 | Out-String

    # 解析存活数
    if ($result -match 'missed\s*=\s*(\d+)') {
        $missed = [int]$Matches[1]
        $totalSurvived += $missed
        Write-Output "存活变异：$missed"

        if ($missed -gt 0) {
            # 详细解析存活位置
            $jsonOut = "D:\pks-tmp\mutants-$(Split-Path $path -Leaf).json"
            cargo mutants --file $path --in-place -j 4 --timeout 60 -j json 2>&1 | Out-File $jsonOut -Encoding UTF8

            # 注入为任务
            $reason = "survived mutants: $missed 个，详见 $jsonOut"
            powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
              -Action inject -AgentId $agentId -InjectTier 'M' -InjectPath $path -InjectReason $reason | Out-Null
        }
    }

    # 恢复源码（关键！）
    git checkout -- $path
}

Write-Output "=== 批量完成：总存活变异 $totalSurvived，已全部注入为 M 档任务 ==="
```

---

## 6. 不要做的事

- ❌ 不要跳过 `git checkout -- .`（源码污染）
- ❌ 不要对整个 crate 跑 `cargo mutants`（太慢，数小时）
- ❌ 不要忽略 unviable 变异（虽然中性，但说明代码有死逻辑）
- ❌ 不要把 mutation score < 90% 的密码学模块标记为"完成"
- ❌ 不要在 PR 阶段才发现存活变异——应在 test-quality-hardening 完成后立即跑

---

## 7. 与其他技能的协同（双写闭环）

| 协同技能 | 关系 | 触发条件 |
|---------|------|---------|
| [test-quality-hardening](../test-quality-hardening/SKILL.md) | **上游** | 它的输出（done 任务）是我的输入 |
| [fuzz-harness-builder](../fuzz-harness-builder/SKILL.md) | **互补** | 它管随机输入健壮性，我管代码变异检测 |
| coverage-task-ops.ps1 inject | **下游** | 我发现的问题通过 inject 回写任务 |
| **test_knowledge_store** | **知识沉淀** | 每个存活变异必须记录为 test_quality_violations 表（对齐 TestQualityViolation 实体） |

### 发现存活变异后的双写（强制）

**步骤 1**：inject 回写任务（触发修复）
```
powershell -ExecutionPolicy Bypass -File F:\datachain\pks-db\scripts\coverage-task-ops.ps1 `
  -Action inject -InjectTier M -InjectPath 'src/config/merge.rs' `
  -InjectReason "survived mutant: fn fill_defaults line 45, == mutated to !="
```

**步骤 2**：沉淀违规知识（喂母系统 GATE-17 + RAG）
```
cargo run --example test_knowledge_store -- add-violation `
  --violation-type survived_mutant `
  --gate-name GATE-17 `
  --reason 'mutated to !=0, test passed (coincidental pass: version=1==1)' `
  --severity 5
```

**为什么双写**：inject 只管任务流转（一次性），test_knowledge_store 记录的是**可被母系统自学习消费的模式知识**（violation_patterns 表会从这些记录中蒸馏规则）。
