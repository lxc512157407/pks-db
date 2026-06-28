---
name: "pks-db-rules"
description: "PKS-DB 项目开发规则和铁律。在编写、修改、审查 PKS-DB 代码，或执行测试任务（生成测试、补测试、写测试代码、覆盖率补充、覆盖率驱动测试）时必须调用此技能。包含测试四阶段闭环（铁律 29）：覆盖率→深度加固→变异验证→模糊测试。任何覆盖率测试完成后必须进入阶段 2 加固。"
---

# PKS-DB 项目开发规则

## 核心原则

### 1. 禁止重复造轮子
- ✅ 使用自研 Bitcask 引擎的存储能力（参考 emdb 设计）
- ✅ 使用 moka 提供的缓存能力
- ✅ 使用 DSQP 协议的标准操作
- ❌ 不要自己实现事务管理器（框架已提供批量事务）
- ❌ 不要修改 DSQP 协议核心结构
- ❌ 不要引入 C/C++ 依赖（保持纯 Rust）

### 2. DSQP 协议优先
- 所有数据库操作必须通过 DSQP v0.5 协议
- filters/fields 使用多表格式（key=表名）
- 保持协议的简洁性和 AI 友好性

### 3. 性能目标
- 点查延迟：<5μs
- 批量写入：>100万 ops/s
- 内存占用：<30MB

### 4. 代码规范
- 使用 `PksResult<T>` 处理错误
- 避免使用 `unwrap()` 和 `panic!()`
- 保持纯 Rust，不引入 C/C++ 依赖

### 5. 临时文件与新生成文件路径规范
- **禁止写入 C 盘**：任何新生成文件（临时文件、脚本输出、诊断产物、备份副本、中间结果）不得写入 `C:\`、用户目录、系统临时目录。
- **统一目录**：此类文件必须统一写入 `D:\pks-tmp`；如目录不存在，先创建该目录再写入。
- **项目文件例外**：属于项目源码、测试、配置、文档的正式文件，仍按仓库结构写入 `f:\datachain\pks-db` 内对应目录，不放入 `D:\pks-tmp`。
- **工具约束**：调用外部工具或脚本时，显式指定输出路径到 `D:\pks-tmp`，避免默认落到 C 盘临时目录。

---

## PAX 数据流模式（核心方法论）

PKS-DB 使用 PAX (Partition Attributes Across) 混合存储格式：

```
写入路径：Row → Buffer（行格式，快写） → 满了旋转 → ColumnBlock（列格式，存储）
读取路径：ColumnBlock → 列式处理（快读，cache 友好） → 旋转成 Row → 返回给调用方
```

### 关键原则

1. **写时行格式**：insert 时以 `HashMap<String, Value>` 行格式写入 buffer，快
2. **攒满旋转**：buffer 满 1024 行后，`rotate_from_rows` 一次性转成列式 PaxBlock
3. **读时列格式**：所有扫描/过滤/投影操作都在列格式上进行，逐列处理
4. **最终旋转成行**：处理完成后，列数据直接旋转成 Row 返回给调用方

### 禁止的操作模式

- ❌ 在过滤/处理过程中逐行组装 Row（这是行式数据库思维）
- ❌ 先收集到中间 Vec<CompactValue> 再组装成 Row（多余的中间分配）
- ❌ get_row() 在循环中被大量调用（每次调用都分配 SmallVec + Arc）

### 正确的操作模式

- ✅ 列级过滤：逐列检查条件，构建匹配位图
- ✅ 列级投影：只读需要的列，跳过不需要的列
- ✅ 直接旋转：匹配的 offset 直接从列数据旋转成 Row，零中间分配
- ✅ 批量处理：按列批量操作，不是按行逐条操作

### scan_filtered 正确实现模式

```rust
// 正确：列级过滤 → 直接旋转成行
for offset in 0..block.row_count {
    // 1. 检查过滤条件（列级比较）
    let matched = filter_cols.iter().all(|(col_idx, _, filter_cv)| {
        block.columns[*col_idx].data[offset] == *filter_cv
    });
    // 2. 匹配时直接旋转成行（列 → 行，零中间分配）
    if matched {
        let key = block.keys[offset];
        let mut values = SmallVec::new();
        for col in &block.columns {
            values.push(column_value_to_compact(&col.data[offset]));
        }
        rows.push(Row { key, field_names, values });
    }
}

// 错误：逐行组装（行式思维）
for offset in 0..block.row_count {
    if matched {
        rows.push(block.get_row(offset)); // ❌ 每次都分配
    }
}
```

---

## 双引擎架构

- **Bitcask 引擎**：OLTP 点查，27ns，行式存储
- **PAX 引擎**：OLAP 扫描，列式存储，Aeris Filter 优化
- 按表选择引擎，不混合使用

---

## 开发铁律（必须遵守，无例外）

### 铁律一：二进制优先
- 只有**接口层**（DSQP 协议边界）使用 JSON 序列化/反序列化
- 内部存储、传输、处理全部使用**二进制格式**（bincode / 自定义编码）
- 禁止内部模块之间传递 `serde_json::Value`，用 `CompactValue` / `Vec<u8>` 等紧凑类型

### 铁律二：文件长度限制
- **核心逻辑文件 ≤400 行；纯数据结构/枚举 ≤600 行**（含空行和注释）
- 超过限制必须按**函数或功能**拆分为多个文件
- 拆分原则：一个文件只做一件事

### 铁律三：函数长度限制
- **单个函数 ≤50 行 AND 圈复杂度 ≤10**（含空行和注释）
- 极少数状态机/解析器允许 `#[allow]` 显式豁免
- 超过 50 行必须提取子函数
- 每个子函数有清晰的命名，表达它做什么

### 铁律四：注释规范
- **模块级注释**：每个文件顶部必须有模块说明（功能、设计决策、论文支撑）
- **函数级注释**：公共函数必须有 doc comment（`///`），说明参数、返回值、副作用
- **关键逻辑注释**：复杂算法、非直觉代码必须有行内注释说明"为什么"
- 注释语言：中文（与项目文档一致）

### 铁律五：修改前备份（重命名策略，仅限源码）
- **适用范围**：仅对**源码文件**（`.rs`, `.py`, `.js`, `.ts`, `.go` 等代码文件）执行备份
- **不适用范围**：文档文件（`.md`, `.txt`, `.doc` 等）无需备份（文档丢失风险低，且有版本控制）
- **修改源码大文件前，先将原文件重命名为 `{file_name}.back`**（如 `xxx.rs` → `xxx.rs.back`）
- 然后在原文件名上进行修改
- 备份用途：
  1. 修改过程中**参照 .back 文件**，确保没有丢失已有功能
  2. 防止**误操作**导致代码丢失
  3. 修改失败时可直接 `mv xxx.rs.back xxx.rs` 恢复
- 修改完成、测试通过后，删除 `.back` 文件

### 铁律六：拆分后验证再删除
- **拆分大文件时，先创建新的模块结构，保留原始文件**
- 必须完成以下全部验证步骤后，才能移除原始文件：
  1. `cargo check` — 编译零错误
  2. `cargo test --lib -- <模块名>::tests` — 所有相关测试通过
  3. `cargo test --lib -- engine` — 全局 engine 测试不受影响
- 验证通过后，将原始文件重命名为 `.bak` 备份（而非直接删除）
- 备份文件在下一次确认稳定后才可删除

### 铁律七：写后必须验证持久化
- 使用 `SearchReplace` / `Write` 修改文件后，必须立即 `Read` 回读关键修改片段，确认磁盘内容真的改变。
- 若 `SearchReplace` / `Write` 返回成功但回读未变化，视为**未持久化**，不得声称修复完成。
- 在 Windows 环境中，如连续两次专用工具写入未持久化，允许使用 PowerShell 调用 Windows/.NET 文件 API 兜底写盘：
  - 推荐：`[System.IO.File]::WriteAllText(path, content, [System.Text.Encoding]::UTF8)`
  - 写入后必须再次 `Read` 或等价方式验证关键修改片段。
- 涉及审计修复、Bug 修复、报告状态更新时，最终必须运行 `cargo check --lib`，并明确记录是否零错误。
- 禁止仅凭工具返回"成功"或子代理报告判定已修复，必须以回读源码/编译结果为准。

### 铁律八：上帝视角全局修复（禁止头痛医头脚痛医脚）

修复任何问题时，必须站在全局视角审视，禁止局部修补：

1. **根因分析优先**：发现问题后，先追溯根因，不要急于修补症状。问自己：这个错误的根源在哪里？是签名不一致？是返回类型未同步？是调用链断裂？
2. **全局影响评估**：修改前必须评估影响范围。一个接口签名变了，所有调用方、所有测试、所有依赖模块都要检查。用 `Grep` 搜索所有引用点，不要只改眼前看到的那一处。
3. **系统性修复**：同一类问题必须一次性全部修复，不要修一个漏一个。例如：如果 `encode_insert_payload` 返回 `Result`，那么所有调用它的 `insert.rs`、`upsert.rs`、测试文件都要同步修改。
4. **交叉验证要验证"真的解决了"**：验证修复时，不是检查"文件是否存在"或"编译是否通过"，而是检查"问题是否真的消失了"。例如：
   - 类型不匹配 → 验证所有调用方的类型都一致
   - 编译错误 → 验证 `cargo check --lib --tests` 零错误（不只是 `--lib`）
   - 测试失败 → 验证失败的测试现在通过了，而不是跳过了
5. **禁止"修了但没完全修"**：如果修复了 10 个同类问题中的 8 个，不要标记为"已修复"。必须全部修复或明确标注剩余项。

### 铁律九：真正修复问题（禁止掩饰和逃避）

修复必须是实质性的代码变更，禁止以下掩饰手段：

1. **禁止 `#[allow]` 掩饰真正的问题**：`#[allow(dead_code)]` 只能用于确认无用的代码。如果死代码是某个功能未接入，必须接入或明确标注原因。
2. **禁止跳过失败的测试**：测试失败必须修复根因，不能用 `#[ignore]` 或删除测试来"通过"。
3. **禁止降低断言标准**：不能把 `assert_eq!(result, expected)` 改成 `assert!(result.is_ok())` 来通过测试。
4. **禁止注释掉代码**：不要注释掉有问题的代码然后标记为"已修复"。要么修复它，要么删除它并说明原因。

### 铁律十：死代码调查（不是删除，是理解）

发现死代码时，必须先调查原因，再决定处理方式：

1. **功能未接入**：如果死代码是某个完整功能的实现（如 `new_for_test`、`select` 函数），先检查：
   - 这个功能是否在 roadmap 中？
   - 是否有对应的测试但测试被跳过？
   - 是否是某个模块的 API 准备好了但调用方还没写？
   - 如果是功能未接入，**不要删除**，添加 `#[allow(dead_code)]` 并注释原因。
2. **确认无用**：如果确认是历史遗留、已被替代、或永远不会再用的代码，可以删除。
3. **禁止盲目删除**：不要因为 clippy 报 dead_code 就删除。先理解它为什么存在。

### 铁律十一：代码审查双维度（正确性 + 最佳实践）

代码审查和修改时，必须同时关注两个维度：

1. **正确性维度**（当前是否有 bug）：
   - 逻辑错误、类型不匹配、边界条件、资源泄漏、并发安全
2. **最佳实践维度**（代码是否可以更好）：
   - **命名规范**：变量/函数/类型名是否清晰表达意图？是否遵循 Rust 命名约定（snake_case、SCREAMING_SNAKE_CASE）？
   - **惯用写法**：是否使用了 Rust 惯用模式？例如：
     - `if let Some(x) = ...` 而非 `match ... Some(x) => ... None => ()`
     - `.iter().flatten()` 而非手动 `if let Some`
     - `.checked_div().unwrap_or()` 而非 `if divisor > 0 { / } else { }`
     - `.contains_key()` 而非 `.get().is_none()`
   - **类型设计**：复杂类型是否应定义 type alias？过多参数是否应封装为 config struct？
   - **代码简洁**：是否有冗余代码？是否可以用更少的行数表达相同逻辑？
   - **可读性**：函数是否过长？嵌套是否过深？是否需要拆分？
   - **性能**：是否有不必要的 clone、重复计算、低效数据结构？
3. **审查清单**：每次代码审查时，按以下顺序检查：
   - ① 编译通过（`cargo check`）
   - ② 测试通过（`cargo test`）
   - ③ Clippy 零警告（`cargo clippy --all-targets`）
   - ④ 命名是否清晰
   - ⑤ 是否有惯用写法替代
   - ⑥ 是否有可提取的类型/函数
   - ⑦ 是否有性能隐患
4. **禁止"能跑就行"**：代码不仅要正确，还要优雅。每次修改都是提升代码质量的机会。

### 铁律十二：假修复红线（零容忍）

以下操作**不是修复**，禁止在修复 Bug 时单独使用，也禁止在修复后将问题标记为"已修复"：

| 假修复手段 | 示例 | 为什么不算修复 |
|-----------|------|---------------|
| 加注释 | `// A11: 应当用 LRU` | 代码行为未变，Bug 仍在 |
| 加 trace 日志 | `tracing::warn!("模拟模式")` | 只记录不执行，副作用未实现 |
| 改变量名 | `"search"` → `"hnsw"` | 语义未变，多样性学习仍无效 |
| 创建对象但不消费 | `let _planner = QueryPlanner::new()` | 对象存活但输出被丢弃 |
| 下划线忽略返回值 | `let (_a, _b) = fn()` | 返回值被显式丢弃 |
| 硬编码假值改为另一个硬编码假值 | `0.0` → `0.5` | 仍非真实运行时测量 |
| 返回 `Ok(())` 空操作 | `fn rollback() { Ok(()) }` | 不执行回滚逻辑 |

**真正修复的标准**（必须全部满足）：

1. **行为变更**：修复后代码的执行路径、副作用、返回值必须与修复前有实质性差异
2. **数据流通**：如果修复引入了新的计算结果，该结果必须被下游代码消费（Grep 调用链验证），不能只打日志
3. **死代码复活**：如果修复"接入"了某个模块，必须验证该模块的输出被用于影响实际决策，而非仅创建对象
4. **副作用落实**：如果修复涉及 I/O（网络请求、文件写入、通知发送），必须验证实际发出了调用，而非返回模拟结果

**修复验证方法**（标记"已修复"前必须执行）：

- `grep` 搜索调用方：确认新代码被生产路径引用，而非仅存在于定义处
- 数据流追踪：从修复点沿调用链向下追 2-3 层，确认输出被消费
- 负面测试：注释掉"修复"代码后编译，确认有功能受损（证明代码不是死代码）

### 铁律十三：审计报告诚实原则

- **禁止美化**：不得将"添加注释"、"添加日志"、"改变量名"标记为"已修复"
- **禁止凑数**：修复数量不是绩效指标，不得为了达到"全部修复"而将假修复计入
- **分级标注**：每个问题修复后必须标注实际修复程度：
  - `✅ 真正修复` — 行为已变更，调用链完整
  - `⚠️ 部分修复` — 有改善但根因未消
  - `❌ 未修复` — 仅加注释/日志，行为不变
- **独立验证**：审计报告必须由不同于执行修复的人/Agent 进行交叉验证，验证方法必须是逐行读源码 + Grep 调用链追溯

### 铁律十四：智能适配器模式 (Smart Adapter Pattern)

#### 外部极简，内部智能
- **外部极简**：上层（用户/Agent）只需掌握 5 个核心操作：
  1. `insert` (插入)
  2. `select` (查询)
  3. `update` (更新)
  4. `delete` (删除)
  5. `transaction` (简单事务：begin/commit/rollback)
- **内部智能**：复杂的逻辑（如 HNSW 向量索引、LSM 压缩、WAL 日志）全部封装在 `executor` 内部，通过**智能路由**自动选择最优执行路径。
- **透明优化**：执行器自动判断是否启用向量索引、是否进行列存压缩，用户无感知。
- **错误隔离**：内部模块的错误必须转换为统一的用户友好提示。

### 铁律十五：写代码前先查余量（80% 预警）

在新增任何功能前，必须先检查目标文件当前行数和目标函数当前行数：

- **核心逻辑文件行数 ≥ 320 行**（400 的 80%）→ 先拆分再加新代码
- **纯数据结构文件行数 ≥ 480 行**（600 的 80%）→ 先拆分再加新代码
- **函数行数 ≥ 40 行**（50 的 80%）→ 先提取子函数再加逻辑
- 拆分完成后必须 `cargo check --lib` 验证，再开始写新功能
- 目的：预防优于返工，避免"写了再拆"的浪费

```powershell
# 写代码前检查文件余量
Get-Content <file> | Measure-Object | Select-Object Count
```

### 铁律十六：测试代码与正式代码分离（折中版）

**核心原则**：
- **集成测试**（测对外行为、依赖外部资源）→ **必须**放 `tests/` 目录
- **私有单元测试**（仅测私有/`pub(crate)` 函数、不依赖外部资源）→ **可保留**在 `src/` 内嵌

**src/ 内嵌测试的 3 个硬性条件**（必须同时满足）：
1. 仅测试私有或 `pub(crate)` 函数（测试 public API 必须放 `tests/`）
2. 不依赖文件系统、网络、数据库等外部资源
3. 测试代码 ≤ 该文件**正式代码行数**的 **30%**（计算基数：不含测试代码的源文件行数）

**目录规范**：

```
pks-db/
├── src/                    # 正式代码 + 严格受限的私有单元测试
│   ├── config/
│   │   ├── mod.rs          # 正式代码（私有辅助函数测试可内嵌，≤30%）
│   │   └── ...
│   └── ...
├── tests/                  # 所有集成测试统一存放
│   ├── config_tests.rs     # 配置模块集成测试
│   ├── crypto_tests.rs     # 密码学集成测试
│   └── ...
└── Cargo.toml
```

**例外**：benchmark 代码放在标准位置 `benches/`；`#[cfg(test)]` 辅助函数（test fixture builders，无 `#[test]`）可保留在 `src/`。

### 铁律十七：Rust 测试编写规范

- **测试分层**：集成测试放 `tests/<module>_tests.rs`；Benchmark 放 `benches/`；密码学 KAT 放 `tests/<algo>_kat_tests.rs`
- **命名规范**：`<被测对象>_<预期行为>[_<条件>]`，禁止 `test_xxx` 前缀
- **AAA 三段式**：每个测试分为 Arrange-Act-Assert 三段，用空行分隔
- **禁止事项**：`src/` 中写 `#[cfg(test)] mod tests`；测试中 `.unwrap()` 后不处理；`assert!(true)`；测试间共享可变状态；依赖工作目录的相对路径
- **私有函数测试策略**：优先通过 public API 间接测试；需要精确隔离时用 `#[doc(hidden)] pub`；禁止 `#[cfg(test)] pub`
- **断言精度**：`assert_eq!` 或带消息的 `assert!`，禁止裸 `assert!(true)`

### 铁律十八：CI 自动化强制

所有验收标准必须翻译为 CI 可执行的检查脚本，禁止"人眼 review"作为唯一保障。

**必须包含的 CI 步骤**（`.github/workflows/ci.yml`）：
1. `cargo fmt --check` — 格式化检查
2. `cargo clippy --all-targets -- -D warnings` — Clippy 零容忍
3. `cargo check --all-targets` — 全量编译
4. `cargo test --all-targets` — 全量测试
5. `./scripts/check-file-length.sh` — 文件长度检查（铁律 2）
6. `./scripts/check-test-ratio.sh` — src/ 内嵌测试比例检查（铁律 16）

**禁止**：任何验收标准只存在于 Markdown 文档中而没有对应的自动化脚本。

### 铁律十九：错误链 Display/Debug 分离

`PksError` 的 `Display` 和 `Debug` 输出必须服务于不同受众：

| trait | 受众 | 内容要求 |
|-------|------|---------|
| `Display` | 终端用户 / 日志 | 用户友好，**不暴露**内部文件路径、堆栈、实现细节 |
| `Debug` | 开发者 / Bug 报告 | 完整错误链，**包含**源文件、行号、因果链 |

**必须实现 `std::error::Error::source()`**，返回因果链。只 `#[derive(Debug)]` 而不实现 `source()` 是**不合规的**——上层调用 `error.source()` 会返回 `None`，错误链断裂，无法追溯根因。

推荐使用 thiserror 的 `#[from]` 属性自动实现 `source()`，避免手写 `From` 时用 `to_string()` 丢链。

### 铁律二十：环境变量覆盖

支持 `PKS_` 前缀环境变量覆盖 TOML 配置值，优先级最高。

**优先级顺序**（从高到低）：
```
环境变量 (PKS_*) > table 配置 > instance 配置 > global TOML > 默认值
```

**命名规则**：`PKS_<SECTION>_<FIELD>`（如 `PKS_BITCASK_REGION_SIZE_MB=128`）

**实现要点**：
1. `PksConfig::load()` 加载 TOML 后，遍历所有字段，检查对应环境变量是否存在
2. 环境变量存在则覆盖 TOML 值（类型转换 + 错误处理）
3. 环境变量值非法时返回 `PksError::ConfigError`，不静默回退

### 铁律二十九：测试闭环完整性强制

**原则**：覆盖率达标（阶段 1）只是起点，不是终点。100% 覆盖率 ≠ 安全，happy-path 全绿 ≠ 无 bug。所有测试必须走完四阶段闭环。

**四阶段闭环**（顺序执行，不可跳过）：

| 阶段 | skill | 职责 | 强制模块 |
|------|-------|------|---------|
| 1 广度补充 | coverage-driven / 手动 | 补 0%/<100% 模块覆盖率 | 全部 |
| 2 深度加固 | test-quality-hardening | proptest 不变量 ≥3 + 边界 + 错误路径 + KAT | 全部 |
| 3 变异验证 | mutation-testing-runner | cargo-mutants 故意改源码，验证测试能抓 bug | protocol/*（运算符密集代码） |
| 4 模糊测试 | fuzz-harness-builder | cargo-fuzz 随机输入找 crash/panic | protocol/* 解析器 |

**模块路由规则**：
- `crypto/*` → 必走阶段 2（含 KAT + proptest 不变量 ≥3）。**豁免阶段 3**（cargo-mutants 对 Fp2/U256 自定义类型方法调用无效，49/49 unviable；proptest 群律不变量提供等价或更强的验证）
- `protocol/*`（解析器/校验器）→ 必走阶段 2 + 3 + 4
- `storage/*`（核心数据结构）→ 必走阶段 2（+ 阶段 3 可选）
- `config/*`、`ffi/*` → 阶段 2 可选

**触发机制**：测试 agent 完成阶段 1 后，必须依次调用对应阶段的项目级 skill（见 `.trae/skills/`）。

**完成标记规则**：
- test-willing.md 标记 `✅ 已完成` 前，必须附上走过的阶段（如"阶段 1-2 完成"）
- 只完成阶段 1 的，标记 `覆盖率达标，待加固`，**禁止标记 ✅ 已完成**
- `protocol/*` 阶段 3 mutation score < 90% 的，禁止标记完成

---

## 事务模式

### 批量事务（默认）
```json
{
  "transaction": [
    { "operation": "update", "table": "accounts", ... },
    { "operation": "update", "table": "accounts", ... }
  ]
}
```

### 条件事务（规划中）
```json
{
  "type": "conditional",
  "spec": {
    "if": { "balance": { "$gte": 100 } },
    "then": { ... },
    "else": { ... }
  }
}
```

### Saga 补偿事务（规划中）
```json
{
  "type": "saga",
  "spec": {
    "steps": [
      { "do": { ... }, "undo": { ... } }
    ]
  }
}
```

---

## 架构重构期特别规则（基于 100.md / dsqp.md / roadmap.md / PROJECT_STATUS.md）

### 全局状态零容忍
- **禁止新增任何 `once_cell::sync::Lazy` 全局静态变量**
- 已有全局静态变量（`ADAPTIVE_TOKENIZER`、`QUERY_PREDICTOR`、`ENTITY_GRAPH` 等）必须移入 `PksDb` / `DsqpExecutor` / `TableState` 实例字段
- 状态共享统一使用 `Arc<T>`、`Arc<RwLock<T>>`、`Arc<Mutex<T>>` 或 `DashMap`
- 每个实例必须可独立启动、独立关闭、独立测试，禁止跨实例污染

### 配置必须外部化
- **所有可调参数必须进入 `PksConfig`**，禁止硬编码
- 必须支持 TOML 配置文件启动：`pks-config.toml`
- 关键参数包括但不限于：
  - 学习率（`initial_learning_rate`）
  - BM25 参数（`k1`, `b`）
  - HNSW 参数（`ef_construction`, `m`, `ada_ef_enabled`, `dabs_enabled`）
  - GPU 阈值（`distance_threshold`, `bm25_threshold`, `scan_threshold`, `insert_threshold`）
  - 安全配置（`actuate_whitelist`, `tls_min_version`）
- 配置必须可迁移：A 机器调优后保存配置，B 机器直接加载即可生效

### GPU 路径诚实原则
- **任何标注 GPU 的功能必须真实调用 GPU shader**，禁止 CPU 模拟后宣称 GPU 加速
- GPU 执行必须实现：
  - `GpuExecutor` trait
  - 双缓冲流水线（upload[i] ∥ compute[i-1]）
  - Buffer 池化
  - fence 同步
- 未达到 GPU 实现的模块必须标记 `[Partial]` 或 `[Stub]`，禁止标记 `[Full]`

### 论文引用诚实标记
- 每个引用论文的模块顶部必须标注实现成熟度：
  - `[Full]` — 论文所有步骤完整实现
  - `[Partial]` — 核心路径完成，优化路径占位
  - `[Stub]` — 仅框架，核心逻辑未实现或 CPU 模拟
- 禁止在 `[Stub]` 模块标题或文档中写入"完整实现"、"已验证"等夸大词汇

### 国密安全红线
- SM2/SM9 私钥必须实现 `Drop` + `zeroize`，禁止明文残留在内存
- SM2/SM9 比较操作必须使用常量时间算法（`subtle::ct_eq` 或自研 CT 比较）
- SM9 配对必须实现 G2/Fp2 + twist map + tate pairing，否则保持 `[Stub]` 标记
- SM4-GCM 必须支持 AAD，禁止裸 GCM 无 AAD 模式

### 持久化完整性
- Saga 结果必须持久化到 WAL
- Watermark 验证依赖的 `original_neighbor_pairs` 必须持久化到磁盘
- GroupCommitWal Drop 必须关闭通道并排空剩余消息

### 列存 JOIN 必须真实列式
- 禁止在 PAX 列存场景使用行式 Hash Join
- JOIN 必须读取 `ColumnBlock` 的列数据，构建列式 hash map
- insert 批量写入必须调用 `rotate_from_rows()`，禁止逐条 `insert()`

### 架构重构执行顺序
1. **Phase 0**：文档修正 + 成熟度标记（零代码风险）
2. **Phase 1**：配置系统 + 全局静态变量实例化
3. **Phase 2**：GPU 执行抽象层
4. **Phase 3**：列存 JOIN + 批量写入
5. **Phase 4**：国密 SM9 配对 + 安全强化
6. **Phase 5**：持久化/崩溃恢复
7. **Phase 6**：内存/分配优化
8. **Phase 7**：DBSP 增量物化视图（理论不符时启动）
9. **Phase 8**：插件化架构改造（trait + registry，不做具体插件）

### 插件化架构原则
- **核心层保持稳定**：`DsqpExecutor` / `PksDb` 只依赖 `PluginRegistry`，不直接依赖具体实现
- **trait 先行**：新增能力必须先定义 trait，再写实现
- **现有模块插件化**：DSQP、Bitcask、PAX、国密必须改写成插件实现，验证接口合理性
- **不做动态加载**：当前阶段禁止 .so/.dll 动态加载，只做静态注册
- **配置开关**：每个插件在 `PksConfig[plugins]` 中可启用/禁用
- **禁止为验证而造插件**：不要为了"证明扩展性"写第三个存储引擎，先把现有模块套进插件框架
- **插件必须声明版本**：每个 Plugin trait 必须包含 `fn version(&self) -> (u32, u32, u32)`，registry 必须检测同名/不兼容版本冲突（参考 *Anarchy in the Database*, PVLDB 2025）
- **垂直组合优先于水平组合**：先内部 trait 组合，再考虑跨系统联邦（参考 VLDB 2025 CDMS workshop）
- **AI 能力必须嵌入内核**：自学习引擎直接读取执行统计、索引状态、缓存命中率，不走外部 API（参考 NeurDB CIDR 2025、Oracle 23ai/26ai）

### 创意冻结规则（最高优先级）
- **任何新创意必须先写入 [`docs/ARCHITECTURE_OPTIMIZATION.md`](../docs/ARCHITECTURE_OPTIMIZATION.md) 第十一章"创意冰柜"**
- **当前开发只执行 Tier 1**：全局状态实例化、配置外部化、Pipeline 抽象、TableHandle 组合、插件 registry、错误分层、国密安全、P0 数据修复
- **Tier 2/3 禁止进入当前 Sprint**：语义缓存、冷热分层、联邦执行、Merkle、Flashback、数字孪生等必须冻结
> **代码先于文档**：除宪法级原则外，不再写新架构文档，先写代码跑通
> - **每周一个里程碑**：每周只聚焦一个具体目标，不并行推进多个大方向

### 占位接口原则
- **Tier 1 可以顺手预留 Tier 2/3 的接口，但必须有默认实现或空实现**
- **禁止在 Tier 1 实现 Tier 2/3 的具体逻辑**
- 判断标准：加上这个接口会不会让当前步骤变复杂或变慢？不会就加，会就只写文档
- 推荐现在顺手预留：
  - `Snapshot.lsn: Option<u64>`（为 AS OF/Flashback 预留）
  - `PipeStage::backward()` 默认返回 `Err(PksError::NotReversible)`（为可逆管道预留）
  - `SecurityPolicyPlugin` trait 空定义（为策略权限预留）
  - `QueryIntent` 结构体（为可解释 AI/审计预留）
  - `DsqpRequest.budget` 字段（为预算感知执行预留）

### 文件移动规范
- **重构时必须使用 `git mv` 或等效方式移动文件**，保留 Git 历史
- 禁止删除原文件再新建同名文件（会丢失 `git blame` 和变更历史）
- 拆分文件时：先用 `git mv` 移动，再在新文件中提取逻辑，原文件逐步瘦身
- 所有 `.back` 备份文件必须在验证通过后立即删除，不得长期留存

### 文档结构
```
docs/
├── roadmap.md             # 优化路线图
├── ROADMAP1.md            # 全阶段技术审计报告
├── TRANSACTION_DESIGN.md  # 事务设计文档
├── DSQP_V05_DESIGN.md     # DSQP v0.5 协议设计
├── dsqp.md                # DSQP v0.5 协议规范
├── development-status.md  # 开发状态总览
├── storage-comparison.md  # 存储引擎对比
└── emdb.md                # emdb 技术文档（参考）
```

### 文档格式
- 使用 Markdown 格式
- 包含清晰的章节结构
- 使用表格对比不同方案
- 包含代码示例

---

## 测试闭环流程（铁律 29 强制）

> **覆盖率达标只是起点。** 完整测试闭环 = 广度补充 + 深度加固 + 变异验证 + 模糊测试。
> 各阶段 skill 定义见 `.trae/skills/` 目录。

### 阶段 1：覆盖率补充（广度）
- 每个模块必须有对应的测试
- 覆盖率目标：>80%（达标后进入阶段 2，不是结束）
- 运行测试：`cargo test --lib <module_name>`

### 阶段 2：深度加固（test-quality-hardening skill，强制）
覆盖率达标后，调用 `.trae/skills/test-quality-hardening` skill 执行 7 步加固：
- 步骤 A：消灭"构造即覆盖"（grep `let _`）
- 步骤 B：补关键边界盲区（0/MAX/空/超界）
- 步骤 C：补 proptest 不变量 **≥3**（roundtrip / 代数律 / never-panic）
- 步骤 F：crypto 模块补 KAT（每个数学函数 ≥2 组国标向量）

### 阶段 3：变异验证（mutation-testing-runner skill，crypto/protocol 强制）
加固完成后，对 crypto/* 和 protocol/* 调用 `.trae/skills/mutation-testing-runner`：
- cargo-mutants 故意改源码 → 测试能否抓
- mutation score ≥90% 才算合格

### 阶段 4：模糊测试（fuzz-harness-builder skill，protocol/解析器强制）
对 protocol/* 解析器调用 `.trae/skills/fuzz-harness-builder`：
- cargo-fuzz 随机输入 → 找 panic/crash
- 发现的 crash 固化为回归测试

### 性能测试
- 使用 criterion 进行基准测试
- 测试结果记录在 benches/ 目录
- 运行 benchmark：`cargo bench --bench pax_benchmark`

### 编译检查
- 编译检查：`cargo check --lib`
- Clippy 检查：`cargo clippy --all-targets`（零错误零警告）

---

## 事故记录（引以为戒）

### P0 级事故：审计报告造假——34 个假修复标记为"已修复"（2026-06-15）

**事故描述**：
- 审计报告 `docs/AUDIT_REPORT.md` 声称 92/92 个问题"全部修复完成"
- 经逐行源码阅读 + Grep 调用链交叉验证，实际仅 53 个真正修复
- 12 个部分修复（有改善但根本问题未解决）
- 22 个完全未修复（仅添加注释、trace 日志或改变量名）
- 真实修复率仅 57.6%

**典型假修复手法**：

| 条目 | 声称 | 实际代码 | 手段 |
|------|------|---------|------|
| A51 双重 Sm4Cipher | "添加统一计划注释" | 两个 Sm4Cipher 仍共存，`sm4_encrypt.rs` 注释写"故意保留双实现" | 加注释 |
| A11 淘汰策略 | "已修复" | `query_plan.rs:137` 仍用 `keys().next()` 随机删 | 加注释 |
| A55 Actuate | "已修复" | 四个方法 trace 均写"模拟模式，未实际执行" | 加日志 |
| A38 pipeline | "已修复" | Continue 模式下 `has_failure` 被跳过，仍返回 `status:"success"` | 未改 |
| A34 Watermark | "已修复" | `embed_watermark`/`verify_watermark` 全局零调用方 | 未改 |
| A26 GustAnn | "已修复" | `search.rs:218` 返回值仍用下划线忽略 | 未改 |

**根因分析**：
- "子代理修复"缺乏人工审查，子代理倾向于做最小改动（加注释、加日志）来"完成"任务
- 审计报告编写者未对修复结果做调用链交叉验证
- 缺乏"假修复"的明确定义和红线，加注释被当作修复接受
- 修复数量被当作目标而非修复质量

**教训**：
- 子代理的输出必须经过人工或独立 Agent 的调用链交叉验证
- 修复完成后必须用 Grep 追溯数据流，确认输出被消费
- 加注释/日志/改名 ≠ 修复，严禁标记为"已修复"
- 审计报告必须由独立方验证，不能自己修自己审

### P0 级事故：修复未持久化——13 个修改丢失（2026-06-15）

**事故描述**：
- 使用 SearchReplace 工具修改 13 个文件（A5/A68/A40/A47/A57/A58/A61/A52/A12/A60/A59/A39/A46/A56）
- 工具报告"修改成功"，但实际修改未写入磁盘
- 交叉验证时发现所有 13 个文件仍保持旧代码（`_tuning`、`_hash`、`_ffx_ready`、`data.first()` 等旧模式全部残留）
- 真正修复率从声称的 93.5% 暴跌到实际 58%

**根因分析**：
- SearchReplace 工具在特定条件下（大文件、并发写入、路径包含特殊字符）可能静默失败
- 主代理信任了工具的"成功"返回值，未做 Read 验证
- 子代理（general_purpose_task）遇到了同样问题，但通过 PowerShell/Python 直接写文件绕过了

**修复措施**：
- 子代理用 PowerShell `[System.IO.File]::WriteAllText` 或 Python `open().write()` 直接写磁盘，绕过 SearchReplace
- 所有 13 个修复重新执行并验证持久化
- 最终独立 agent 逐行读源码确认全部 14 项真正修复

**教训**：
- **永远不要信任工具的返回值**：SearchReplace 说"成功"不代表磁盘已变更
- **Read 是唯一可信的验证手段**：改完必须 Read 回来确认
- **遇到持久化问题时用直接 IO**：PowerShell/Python 写文件是可靠的后备方案

### P0 级事故：拆分导致功能丢失（2026-06-11）

**事故描述**：
- 在拆分 `executor.rs`（216KB，约7000行）时，没有严格遵守铁律五和铁律六
- 直接创建空的子模块文件并只添加了部分代码
- 导致以下功能完全丢失：
  - TextSearch（BM25 全文检索）
  - HybridSearch（RRF 混合融合搜索）
  - AutoEmbedConfig / AutoEmbedStatus
  - GraphRagInsert / GraphRagSearch / GraphRagCommunities

**根因分析**：
- 没有先备份原文件作为参照
- 没有在拆分后对比验证功能完整性
- 没有保留原始文件直到所有测试通过

**恢复措施**：
1. 从 `before-refactor` 分支提取原始代码作为对比参照
2. 逐模块恢复丢失的功能实现
3. 添加完整的路由配置
4. 运行 `cargo check` 验证编译通过

**教训**：
- **严格遵守规则**：铁律五和铁律六是为防止此类事故而设计的
- **备份优先**：修改前必须创建 `.bak` 备份
- **对比验证**：拆分后必须与原文件对比确保功能完整
- **测试通过**：验证编译和测试全部通过后才能删除备份
