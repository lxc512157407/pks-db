# PKS-DB 项目规则

> **完整规则**：`.trae/skills/pks-db-rules/SKILL.md`

## 核心原则
- 禁止重复造轮子
- DSQP 协议优先
- 使用 PksResult<T> 处理错误
- 避免 unwrap() 和 panic!()
- 新生成的临时文件、备份文件、中间产物禁止放在 C 盘，统一放到 `D:\pks-tmp` 目录
- **项目根目录只允许存放项目级核心文件**（Cargo.toml/README.md/配置文件等），杂散脚本、日志、编译产物、运行时数据必须归位到指定目录（铁律 28）
- **所有文件写入必须使用 UTF-8 编码（Without BOM）**；PowerShell 读文件必须加 `-Encoding UTF8`

## 文件编码强制规范

> **铁律 27**

1. **Write / SearchReplace 写入的所有文件必须为 UTF-8 Without BOM。**
2. **PowerShell `Get-Content` 读取含中文的文件时，必须加 `-Encoding UTF8`**，否则中文匹配/比对会失败。
3. **写入后验证**：`Get-Content <file> -Raw -Encoding UTF8 | Measure-Object` 确认字符数正确。
4. **禁止**：写入后出现乱码（锘縃、鐩綍 等典型 GBK/ANSI 乱码特征）。
5. **SVG/HTML/TOML/Markdown/Rust 源码统一 UTF-8。**

## 终端竞争策略

最多同时 5 个终端。当所有终端都被占用时，执行以下策略：

1. **不等待**：禁止 `wait_ms_before_check` 轮询等待终端空闲。
2. **切换任务**：查看 TodoWrite 中是否有不依赖终端的待办事项（读文件、编辑文件、搜索代码等），优先切换到那些任务。
3. **完成非终端任务后回查**：非终端任务完成后，重新检查终端状态。若有空闲终端，立即使用；若仍全满，继续做下一个非终端任务。
4. **无其他任务时**：只有当所有待办事项都需要终端、且终端全满时，才允许等待。

简言之：**5 终端全满 → 做别的 → 做完再看 → 有空就用，不干等。**

## 临时文件与新生成文件路径规则
- **禁止写入 C 盘**：任何新生成文件（临时文件、脚本输出、诊断产物、备份副本、中间结果）不得写入 `C:\`、用户目录、系统临时目录。
- **统一目录**：此类文件必须统一写入 `D:\pks-tmp`；如目录不存在，先创建该目录再写入。
- **项目文件例外**：属于项目源码、测试、配置、文档的正式文件，仍按仓库结构写入 `f:\datachain\pks-db` 内对应目录，不放入 `D:\pks-tmp`。
- **工具约束**：调用外部工具或脚本时，显式指定输出路径到 `D:\pks-tmp`，避免默认落到 C 盘临时目录。

## 质量标准：顶级开源项目
- 对标对象：TiKV / sled / datafusion / ring / RustCrypto
- 所有 Plan 的验收标准默认按顶级开源项目级别制定
- 代码审核必须客观严格，不达标即返修

## 序列化分层原则（DSQP 铁律）
- **接口层**（用户可见）：TOML / JSON 文本序列化（如 `PksConfig` 读写 `pks.toml`）
- **操作层**（内部运行）：二进制序列化（如 `bincode`，禁止 TOML/JSON）
- 任何内部状态持久化必须用二进制，不走文本序列化

## PAX 数据流模式
```
写入路径：Row → Buffer（行格式） → 满了旋转 → ColumnBlock（列格式）
读取路径：ColumnBlock → 列式处理 → 旋转成 Row → 返回给调用方
```

## 双引擎架构
- **Bitcask 引擎**：OLTP 点查，27ns，行式存储
- **PAX 引擎**：OLAP 扫描，列式存储，Aeris Filter 优化

## 开发铁律（27 条）

> 铁律编号为固定标识，不随分组调整。引用时使用编号（如"铁律 18"）。
> 铁律 4（原"注释规范"）已合并入铁律 21（注释密度与质量强制）。

### A. 编码规范（写代码时的硬约束）

| 铁律 | 内容 |
|------|------|
| 2 | 文件长度限制（核心逻辑 ≤400 行；纯数据结构/枚举 ≤600 行） |
| 3 | 函数长度限制（≤50 行 **AND** 圈复杂度 ≤10；极少数状态机/解析器允许 `#[allow]` 显式豁免） |
| 21 | **注释密度与质量强制**（含原铁律 4：算法/业务函数必须分段注释"为什么"，4 层注释体系 + CI 检测） |
| 22 | **代码重复度上限**（>3 处相似代码必须提取公共函数） |

### B. 预防机制

| 铁律 | 内容 |
|------|------|
| 15 | **写代码前先查余量**（80% 预警） |

### C. 流程规范

| 铁律 | 内容 |
|------|------|
| 5 | 修改前备份（仅限源码，重命名为 .back） |
| 6 | 拆分后验证再删除 |
| 7 | 写后必须验证持久化 |

### D. 修复原则

| 铁律 | 内容 |
|------|------|
| 8 | 上帝视角全局修复 |
| 9 | 真正修复问题（禁止掩饰） |
| 10 | 死代码调查 |
| 12 | 假修复红线 |
| 13 | 审计报告诚实原则 |

### E. 审查规范

| 铁律 | 内容 |
|------|------|
| 11 | 代码审查双维度 |
| 18 | **CI 自动化强制**（所有验收标准必须翻译为 ci.yml，禁止人眼 review） |

### F. 测试规范

| 铁律 | 内容 |
|------|------|
| 16 | **测试代码与正式代码分离**（集成测试必须放 tests/；私有单元测试可留 src/，测试代码 ≤ 该源文件**正式代码行数**的 30%） |
| 17 | **Rust 测试编写规范**（分层、命名、AAA 模板、私有函数策略） |

### G. 工程实践

| 铁律 | 内容 |
|------|------|
| 1 | 二进制优先 |
| 14 | 智能适配器模式 |
| 19 | **错误链 Display/Debug 分离**（Display 用户友好不含内部路径；Debug 完整链路；**必须实现 `std::error::Error::source()`**） |
| 20 | **环境变量覆盖**（`PKS_` 前缀可覆盖 TOML，优先级最高） |
| 25 | **插件命名规范强制**（`Plugin::name()` 必须为 `<category>:<vendor>.<name>` 格式，CI 自动检查） |
| 26 | **IDE 缓冲区写入验证强制**（修改现有文件后必须用 PowerShell 直读磁盘验证；工具回显不算落盘） |
| 28 | **根目录与文件归位规范**（根目录禁放杂散脚本/日志/编译产物/运行时数据，必须归位到 `scripts/`、`scripts/archive/`、`sbom/`、`tests/fixtures/` 等指定目录） |

### 铁律 15 详解：写代码前先查余量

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

### 铁律 16 详解：测试代码与正式代码分离（折中版）

**核心原则**：
- **集成测试**（测对外行为、依赖外部资源）→ **必须**放 `tests/` 目录
- **私有单元测试**（仅测私有/`pub(crate)` 函数、不依赖外部资源）→ **可保留**在 `src/` 内嵌

**src/ 内嵌测试的 3 个硬性条件**（必须同时满足）：
1. 仅测试私有或 `pub(crate)` 函数（测试 public API 必须放 `tests/`）
2. 不依赖文件系统、网络、数据库等外部资源
3. 测试代码 ≤ 该文件**正式代码行数**的 **30%**（计算基数：不含测试代码的源文件行数。示例：文件正式代码 200 行，测试最多 60 行；文件总计 ≤ 260 行）

**目录规范**：

```
pks-db/
├── src/                    # 正式代码 + 严格受限的私有单元测试
│   ├── config/
│   │   ├── mod.rs          # 正式代码（私有辅助函数测试可内嵌，≤30%）
│   │   ├── override.rs     # 正式代码
│   │   └── ...
│   └── ...
├── tests/                  # 所有集成测试统一存放
│   ├── config_tests.rs     # 配置模块集成测试
│   ├── config_override_tests.rs  # override 集成测试
│   ├── crypto_tests.rs     # 密码学集成测试
│   ├── sm3_kat_tests.rs    # KAT 测试（独立文件）
│   └── ...
└── Cargo.toml
```

**判断流程**：
1. 测试是否测 public API？→ 是 → 放 `tests/`
2. 测试是否依赖外部资源（文件/网络/DB）？→ 是 → 放 `tests/`
3. 测试代码是否超过文件总行数 30%？→ 是 → 放 `tests/`
4. 以上都为否 → 可保留在 `src/` 内嵌

**例外**：
- benchmark 代码放在标准位置 `benches/`
- `#[cfg(test)]` 辅助函数（test fixture builders，无 `#[test]`）可保留在 `src/`

### 铁律 17 详解：Rust 测试编写规范

> **详细规范**：`.trae/rules/test_naming_conventions.md`（测试文件命名规范细则）
> **实施状态**：2026-07-12 已完成自动重命名，89.7%测试文件符合命名规范
> **最终报告**：`TEST_NAMING_CONVENTIONS_FINAL_REPORT.md`

所有测试代码必须遵循以下规范，确保全项目统一风格，对标 RustCrypto / TiKV 的测试质量。

#### 1. 测试分层

| 层级 | 位置 | 职责 | 命名格式 |
|------|------|------|---------|
| 集成测试 | `tests/<module>_tests.rs` | 验证模块对外行为，通过 public API 调用 | `<功能描述>` |
| 单元粒度集成测试 | `tests/<module>_<sub>_tests.rs` | 当主测试文件 > 300 行时拆分 | 同上 |
| Benchmark | `benches/<module>_bench.rs` | 性能基准测试 | `<模块名>_bench` |
| 密码学 KAT | `tests/<algo>_kat_tests.rs` | 已知答案测试，对照国标向量 | `<算法名>_kat_tests` |

#### 2. 禁止事项

| 禁止项 | 原因 | 替代方案 |
|--------|------|---------|
| `src/` 中写 `#[cfg(test)] mod tests` | 违反铁律 16 | 放到 `tests/` 目录 |
| 测试中使用 `.unwrap()` 后不处理 | panic 不等于断言失败 | 用 `?` 传播或 `assert!(result.is_ok())` |
| 测试用例命名用 `test_xxx` 前缀 | `#[test]` 已标识，前缀冗余 | 用行为描述：`config_preserves_zero_values` |
| `assert!(true)` 或空断言 | 无意义 | 精确断言：`assert_eq!(actual, expected)` |
| 测试间共享可变状态 | 测试污染 | 每个测试独立构造 fixture |
| 依赖工作目录的相对路径 | CI 环境失败 | 用 `env!("CARGO_MANIFEST_DIR")` 或 `tempfile::tempdir()` |

#### 3. 测试模板

```rust
// tests/config_tests.rs
use pks_db::config::PksConfig;

/// 每个测试函数必须有 /// doc 注释说明验证意图
#[test]
fn config_preserves_zero_bm25_b() {
    // Arrange — 构造最小 fixture
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("test.toml");
    std::fs::write(&path, "[bm25]\nk1 = 2.0\nb = 0.0\n")
        .expect("写入测试文件失败");

    // Act — 执行被测行为
    let cfg = PksConfig::load(&path).expect("配置加载失败");

    // Assert — 精确断言，非模糊检查
    assert!(
        (cfg.bm25.b - 0.0).abs() < f32::EPSILON,
        "bm25.b 应保留合法零值，实际为 {}",
        cfg.bm25.b
    );
}
```

**Arrange-Act-Assert 三段式**：每个测试必须清晰地分为构造、执行、断言三段，用空行分隔。

#### 4. 私有函数测试策略

优先级从高到低：

1. **通过 public API 间接测试（首选）**：如果私有函数的行为可以通过 public API 完整观察到，不要暴露私有函数，只测 public API。
2. `#[doc(hidden)] pub`：当私有函数需要精确隔离测试且 public API 覆盖不足时，在声明处加 `#[doc(hidden)] pub`，使其对集成测试可见但不出现在 rustdoc 中。
3. **禁止** `#[cfg(test)] pub`：集成测试是独立 crate，`#[cfg(test)]` 在集成测试编译中不生效。

判断标准：私有函数 ≤ 5 行且逻辑简单 → 用方案 1；否则用方案 2。

#### 5. 测试命名规范

```
<被测对象>_<预期行为>[_<条件>]

示例：
config_preserves_zero_bm25_b          ✓ 行为描述
config_returns_error_on_invalid_toml   ✓ 错误路径
sm3_matches_standard_vector            ✓ KAT
pax_scan_filters_by_zonemap            ✓ 条件场景

test_config_1                          ✗ 无意义前缀 + 数字
test_load                              ✗ 太模糊
test_ok                                ✗ 什么都没说
```

#### 6. 测试质量验收标准

| 维度 | 通过标准 |
|------|---------|
| 正常路径 | 每个 public API 至少 1 个测试 |
| 错误路径 | 每个错误返回分支至少 1 个测试 |
| 边界值 | 0、最大值、最小值、空值 |
| KAT（仅密码学） | 至少 2 组国标测试向量 |
| 独立性 | 无 `static mut`，无测试间依赖 |
| 断言精度 | `assert_eq!` 或带消息的 `assert!`，禁止裸 `assert!(true)` |

### 铁律 18 详解：CI 自动化强制

**原则**：所有验收标准必须翻译为 CI 可执行的检查脚本，禁止"人眼 review"作为唯一保障。

**必须包含的 CI 步骤**（`.github/workflows/ci.yml`）：
1. `cargo fmt --check` — 格式化检查
2. `cargo clippy --all-targets -- -D warnings` — Clippy 零容忍
3. `cargo check --all-targets` — 全量编译
4. `cargo test --all-targets` — 全量测试
5. 文件长度检查脚本（自动扫描 >400/600 行的文件）
6. `src/` 内嵌测试比例检查（自动扫描 >30% 的文件）

**本地预检**：提供 `justfile` 或 `scripts/pre-commit.sh`，开发者在提交前本地跑通：
```bash
just ci   # 等价于运行上述全部检查
```

**禁止**：任何验收标准只存在于 Markdown 文档中而没有对应的自动化脚本。

**最小 CI 步骤清单**（`.github/workflows/ci.yml` 必须包含）：

```yaml
check:
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v4
    - uses: dtolnay/rust-toolchain@stable
      with:
        components: rustfmt, clippy
    - run: cargo fmt --check
    - run: cargo clippy --all-targets -- -D warnings
    - run: cargo check --all-targets
    - run: cargo test --all-targets
    - run: ./scripts/check-file-length.sh   # 铁律 2（核心≤400/数据结构≤600）
    - run: ./scripts/check-test-ratio.sh    # 铁律 16（测试≤正式代码30%）
```

**辅助脚本**：
- `scripts/check-file-length.sh`：扫描 `src/**/*.rs`，核心逻辑文件 >400 行或数据结构文件 >600 行则失败
- `scripts/check-test-ratio.sh`：扫描含 `#[cfg(test)]` 的 `src/` 文件，测试代码占比 >30% 则失败

**PR 模板要求**（`.github/PULL_REQUEST_TEMPLATE.md`）：
> PR 模板必须包含自检清单，开发者在提交 PR 前确认已本地跑通 `just ci` 或等效命令。CI 是事后拦截，PR 自检是事前提醒，两者缺一不可。

### 铁律 19 详解：错误链 Display/Debug 分离

**原则**：`PksError` 的 `Display` 和 `Debug` 输出必须服务于不同受众。

| trait | 受众 | 内容要求 | 示例 |
|-------|------|---------|------|
| `Display` | 终端用户 / 日志 | 用户友好，**不暴露**内部文件路径、堆栈、实现细节 | `"配置错误: region_size_mb 不能为 0"` |
| `Debug` | 开发者 / Bug 报告 | 完整错误链，**包含**源文件、行号、因果链 | `ConfigError { field: "region_size_mb", value: 0, file: "config/mod.rs", line: 42, source: ValidationError }` |

**实现规范**：
```rust
// error.rs
impl fmt::Display for PksError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            PksError::ConfigError(msg) => write!(f, "配置错误: {}", msg),
            // ... 用户可读的消息，不含内部文件路径
        }
    }
}

// 必须实现 source() 返回因果链，不能只 derive Debug
impl std::error::Error for PksError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PksError::ConfigError(_) => None,
            PksError::StorageError { source, .. } => Some(source),
            // ... 包装错误返回 Some(&self.source)
        }
    }
}
```

**关键禁止**：只 `#[derive(Debug)]` 而不实现 `source()` 是**不合规的**——上层调用 `error.source()` 会返回 `None`，错误链断裂，无法追溯根因。

**日志规范**：
- `error!()` 使用 `Display`（`{}`）
- `debug!()` / `trace!()` 使用 `Debug`（`{:?}`）

### 铁律 20 详解：环境变量覆盖

**原则**：支持 `PKS_` 前缀环境变量覆盖 TOML 配置值，优先级最高。

**优先级顺序**（从高到低）：
```
环境变量 (PKS_*) > table 配置 > instance 配置 > global TOML > 默认值
```

**命名规则**：
```
PKS_<SECTION>_<FIELD>
```

**示例**：
```bash
PKS_BITCASK_REGION_SIZE_MB=128     # 覆盖 [bitcask].region_size_mb
PKS_HNSW_EF_SEARCH=200              # 覆盖 [hnsw].ef_search
PKS_BM25_K1=1.8                     # 覆盖 [bm25].k1
PKS_SECURITY_TLS_MIN_VERSION=1.2    # 覆盖 [security].tls_min_version
```

**实现要点**：
1. `PksConfig::load()` 加载 TOML 后，遍历所有字段，检查对应环境变量是否存在
2. 环境变量存在则覆盖 TOML 值（类型转换 + 错误处理）
3. 环境变量值非法时返回 `PksError::ConfigError`，不静默回退
4. Docker/K8s 部署时通过 `env` 或 `configMap` 注入

**目的**：
- 云原生部署的标准配置方式（12-Factor App）
- 容器化场景下无需挂载配置文件
- 运维人员可快速调整参数而无需修改 TOML 文件

### 铁律 21 详解：注释密度与质量强制

**原则**：算法密集型/业务逻辑函数必须有足够的注释让外部贡献者看懂"为什么这样写"，而不是"写了什么"。

**注释分层规范**：

| 层级 | 位置 | 内容要求 | 示例 |
|------|------|---------|------|
| 模块级 | `//!`（文件头） | 模块职责、核心数据流、与谁交互 | `//! PAX 列式存储引擎，负责 OLAP 扫描路径` |
| 函数级 | `///`（函数上方） | 函数意图、参数含义、返回值、错误条件 | `/// 根据过滤条件剪枝 ZoneMap，跳过不可能命中的数据块` |
| 段落级 | `//`（代码块上方） | **为什么**这样做（非"做了什么"） | `// 用逆序遍历：buffer_compact 的最新值在尾部` |
| 行内 | `//`（代码右侧） | 仅在魔法数字/非直觉操作时 | `0.001  // f32 距离精度阈值，由测试向量确定` |

**密度要求**：

| 函数类型 | 最低注释密度 |
|---------|------------|
| 密码学算法（SM2/SM3/SM4/SM9） | 每 3-5 行代码 1 条注释（必须解释算法步骤） |
| 复杂业务逻辑（调度/事务/恢复） | 每 5-8 行代码 1 条段落注释 |
| 简单 getter/setter/trait | 函数级 `///` 即可，无需段落注释 |
| 测试函数 | `///` 说明验证意图（非"测试 XXX"） |

**自动化检测**：

```bash
# 检测无注释的 pub 函数（CI 可执行）
cargo public-api --no-default-features  # 对比文档覆盖率

# 检测长函数无段落注释（自定义脚本）
# scripts/check-comment-density.sh：函数 >20 行且内部 0 条 // 注释则报警
```

**注释密度计算规则**（CI 脚本必须遵循的统一口径）：

> - 统计范围：仅统计非空、非纯符号（`{}`、`;`、`()`）的逻辑代码行
> - 不统计：空行、仅包含 `}` 的行、仅包含 `;` 的行
> - 注释行定义：以 `//`、`///`、`//!`、`/*` 开头的行，或包含 `*/` 的行（仅限该行内）
> - 密度 = 注释行数 / 逻辑代码行数
> - 计算时不包含测试代码（`#[cfg(test)]` 块）

**CI 策略**：注释密度低于阈值时输出 **Warning**（不阻断 PR），但 `cargo public-api` 检测到的无注释 `pub` 函数为 **Error**（阻断）。防止开发者为了凑密度写废话注释，同时确保公开 API 文档完整。

> **Reviewer 裁量权**：铁律 21 的 CI Warning 不阻断 PR，但 PR Reviewer 有权以"注释不足/质量低"为由拒绝合并。Warning 的意义是"引起注意"，而非"自动放行"——机械达成密度阈值但注释内容为废话的，Reviewer 应直接打回。

**关键禁止**：
- 禁止"翻译式注释"：`// 遍历 vec` 紧跟 `for x in vec`
- 禁止无信息注释：`// 处理数据` / `// 返回结果`
- 禁止过时注释：代码已改但注释未更新

### 铁律 22 详解：代码重复度上限

**原则**：>3 处结构相似的代码块必须提取为公共函数/宏/泛型，禁止复制粘贴。

**判定标准**：

| 相似度 | 行数 | 判定 |
|--------|------|------|
| ≥80% 相同 token 序列 | ≥5 行 | 违规 |
| ≥60% 相同 token 序列 | ≥10 行 | 违规 |
| 仅变量名/类型不同的重复 | 任意 | 违规 |

**自动化检测**：

```bash
# 推荐：jscpd（社区广泛使用，免费开源，支持 Rust 语法）
npx jscpd src/ --threshold 5 --format rust --min-lines 5 --min-tokens 50

# 备选：cargo-duplicates（功能更强，但商业工具）
cargo install cargo-duplicates
cargo duplicates --threshold 80 --min-lines 5 src/

# CI 集成（.github/workflows/ci.yml）：
# - run: npx jscpd src/ --threshold 5 --format rust --min-lines 5
#   退出码非 0 即视为违规（Error，阻断 PR）
```

**工具选择说明**：`jscpd` 为首选（开源、社区主流），`cargo-duplicates` 为备选（功能强但商业）。Plan 7 CI 脚本默认集成 `jscpd`。

**注意**：Rust 宏展开可能产生误报，`min-lines` 必须设为 ≥5 以过滤噪声。

**处理方式**：

| 场景 | 解决方案 |
|------|---------|
| 多个函数仅参数不同 | 提取泛型函数 + trait bound |
| 多个结构体仅字段名不同 | 提取宏（如 `impl_override_apply!`） |
| 多个 test 仅数据不同 | 参数化测试（`rstest` crate）或数据驱动 |
| 多个 match 分支结构相同 | 提取公共处理函数 |

**对标**：gpu_tests.rs 的 1D-2048D 测试就是违反此铁律的典型案例——12 个测试函数结构完全相同，仅维度数据和预期值不同，应改为参数化测试。

### 铁律 25 详解：插件命名规范强制

**原则**：所有 `Plugin::name()` 实现必须遵循统一的三段式命名格式，CI 自动检查阻断不合规代码。

**命名格式**：
```
<category>:<vendor>.<name>
```

**字段约束**：

| 字段 | 允许值 | 示例 |
|------|--------|------|
| `<category>` | 6 选 1：`protocol` / `storage` / `security` / `observability` / `optimizer` / `index` | `storage` |
| `<vendor>` | 官方 `pks`，第三方用 vendor id（小写字母+数字+下划线） | `pks` / `acme` |
| `<name>` | snake_case 具体名（小写字母+数字+下划线） | `bitcask` / `sm_crypto` |

**正则校验规则**（CI 脚本使用）：
```
^(protocol|storage|security|observability|optimizer|index):[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$
```

**命名示例**：

| 插件 | 合规 name() |
|------|------------|
| 官方 Bitcask | `storage:pks.bitcask` ✓ |
| 官方 PAX | `storage:pks.pax` ✓ |
| 官方 SM Crypto | `security:pks.sm_crypto` ✓ |
| 官方 DSQP | `protocol:pks.dsqp` ✓ |
| 第三方 FAISS | `index:acme.faiss` ✓ |

**违规示例**：

| name() | 违规原因 |
|--------|---------|
| `"bitcask"` | 缺少 `category:` 前缀 |
| `"GPU:bitcask"` | category 必须小写 |
| `"storage:pks.BitCask"` | name 必须全小写 snake_case |
| `"storage:Pks.bitcask"` | vendor 必须全小写 |

**兼容层决策（2026-06-21）**：不做 `PluginRegistry::get_compatible()` 兼容层。`Plugin::name()` 是破坏性强制迁移，所有按 `name()` 路径查询的旧裸名必须迁移到新格式；按 `engine_type()` 路径（如 `create_persistent_backend_by("bitcask")`）是独立维度，不属于插件 name 查询，不改。

**CI 自动化**（`.github/workflows/ci.yml`）：
```yaml
- name: Check plugin naming (铁律 25)
  run: |
    # 扫描 src/plugin/ 所有 fn name(&self) 实现
    # 提取字符串字面量，正则校验格式
    grep -rA1 'fn name(&self) -> &str {' src/plugin/ \
      | grep -oE '"[^"]+"' | tr -d '"' \
      | while read name; do
          echo "$name" | grep -qE '<正则>' || exit 1
        done
```

**关键禁止**：
- 禁止裸名（如 `"bitcask"`）——跨类别同名会冲突
- 禁止大写——命名一致性
- 禁止省略 `vendor`——无法区分官方 vs 第三方

**设计来源**：Plan 18 §18.1（命名规范）+ ADR-011（插件化判定矩阵）。

### 铁律 26 详解：IDE 缓冲区写入验证强制

**触发背景（2026-06-21 实测）**：在 Trae IDE 中，`Write` / `SearchReplace` 工具可能对已打开的现有文件出现"工具回显成功，但磁盘内容被 IDE buffer 旧版本回写覆盖"的情况。典型症状：
- 工具返回的 diff / cat 片段显示已修改
- 但 PowerShell `Get-Content <file> -Raw` 直读磁盘仍是旧内容
- `LastWriteTime` 变化但文件内容/大小仍是旧版本
- 新建文件通常正常，问题主要发生在已打开/被 Read 多次的现有文件

**强制规则**：
1. 修改现有源码文件后，必须用 PowerShell 直读磁盘验证关键字符串：
   ```powershell
   $c = Get-Content <file> -Raw
   $c -match "关键新代码"
   $c -match "应删除的旧代码"
   ```
2. **工具回显、Read 工具、IDE 展示都不算持久化证据**；只有 PowerShell / cargo 编译 / git diff 直读磁盘结果算证据。
3. 若现有文件写入反复丢失，必须采用可靠写入流程：
   - Write 到 `<file>.new`（新文件路径，避开 IDE buffer）
   - PowerShell 验证 `<file>.new` 内容正确
   - `Move-Item <file>.new <file> -Force` 原子替换
   - PowerShell 再次验证目标文件
   - 编译/测试验证
4. 对安全关键文件（crypto / storage / plugin / config）修改后，必须同时记录：
   - 关键字符串存在
   - 旧字符串不存在
   - `cargo check --lib` 或对应测试通过

**禁止**：
- 禁止仅凭 `Write` 工具返回"updated"就宣称落盘成功。
- 禁止用 `Read` 工具作为唯一验证，因为它可能读到 IDE buffer 而非磁盘真实内容。
- 禁止在发现写入丢失后继续用同一种写入方式反复尝试；必须切换到 `.new + Move-Item` 原子替换流程。

**事故来源**：Plan 14 S14.3 `sm2/sign.rs`、`sm9/sign.rs` hedged nonce 改动两次丢失，最终定位为 IDE buffer 覆盖；通过 `.new` 临时文件 + PowerShell `Move-Item -Force` 解决。

### 铁律 28 详解：根目录与文件归位规范

**触发背景（2026-06-27 实测）**：项目根目录曾堆积 2110 个散落文件共 1.9 GB（1995 个 `.profraw` 覆盖率产物、92 个 `.log`、编译产物 `.exe/.pdb`、一次性调试脚本、运行时 saga journal 等），导致：
- 翻页找文件极困难，项目结构不可读
- IDE 索引缓慢，搜索结果被噪声淹没
- 仓库体积虚胖，git 操作变慢

**原则**：项目根目录只允许存放**项目级核心文件**，其余文件必须归位到对应职责目录。

**根目录白名单（仅允许以下文件）**：

| 类别 | 允许的文件 | 说明 |
|------|-----------|------|
| 构建配置 | `Cargo.toml`、`Cargo.lock`、`build.rs`、`rust-toolchain.toml`、`clippy.toml`、`deny.toml`、`.cargo/` | Cargo 标准 |
| 文档入口 | `README.md`、`CHANGELOG.md`、`CONTRIBUTING.md`、`LICENSE`、`FAQ.md`、`mkdocs.yml` | 顶级文档 |
| 容器化 | `Dockerfile`、`docker-compose.yml`、`.dockerignore` | Docker 部署配置 |
| 配置模板 | `config/` | 配置文件模板目录 |
| 构建工具 | `justfile` | 任务运行器 |
| 版本控制 | `.gitignore`、`.git/`、`.github/`、`.trae/` | VCS |
| 项目数据 | `test_data_*`（被 benchmark 引用） | 仅限被代码硬编码引用的数据文件 |
| 工作文档 | `test-willing.md` | 测试进度跟踪 |

**禁止在根目录存放的文件类型及对应归位目录**：

| 禁止类型 | 归位目录 | 示例 |
|---------|---------|------|
| 一次性补丁/修复脚本 | `scripts/archive/` | `_fix_*.py`、`patch_*.ps1`、`fix_*.ps1` |
| 通用工具脚本 | `scripts/` | `check-*.sh`、`pre-commit.ps1` |
| SBOM / 物料清单 | `sbom/` | `*.cdx.json`、`*.cdx.xml` |
| 测试 fixture 数据 | `tests/fixtures/` | 测试用 JSON/TXT/向量 |
| 编译产物 | `target/`（自动） | `*.exe`、`*.pdb`、`*.profraw` |
| 覆盖率产物 | `target/` 或不入库（`.gitignore`） | `*.profraw`、`*.profdata`、`llvm-cov-*` |
| 运行时日志 | `target/` 或不入库（`.gitignore`） | `saga_journal*.jsonl`、`*.log` |
| 临时调试输出 | `D:\pks-tmp`（铁律核心原则） | 一次性诊断 stdout |

**执行要点**：
1. **写新文件前先问归属**：生成任何文件前，判断它属于哪类，写入对应目录而非根目录。
2. **一次性脚本不进根目录**：任何为"修 bug / 补丁 / 临时验证"写的 `.py`/`.ps1`/`.rs` 脚本，直接写 `scripts/archive/`，不要落在根目录。
3. **工具输出显式指定路径**：调用 `cargo llvm-cov`、`cargo test > xxx.log` 等命令时，输出路径显式指向 `D:\pks-tmp` 或 `target/`，禁止默认落根目录。
4. **`.gitignore` 兜底**：根目录 `/*.exe`、`/*.pdb`、`*.profraw`、`*.log`、`saga_journal*.jsonl` 等已在 `.gitignore` 中拦截，防止误入库。

**CI 自动化**（`.github/workflows/ci.yml`）：
```yaml
- name: Check root directory cleanliness (铁律 28)
  run: |
    # 扫描根目录，发现非白名单文件则失败
    # 白名单：Cargo.*、*.toml、build.rs、*.md、LICENSE、justfile、mkdocs.yml、.git*、.cargo、.trae、.github、test_data_*、sm_crypto_bench_result.txt
    illegal=$(find . -maxdepth 1 -type f \
      ! -name 'Cargo.toml' ! -name 'Cargo.lock' ! -name 'build.rs' \
      ! -name 'rust-toolchain.toml' ! -name 'clippy.toml' ! -name 'deny.toml' \
      ! -name '*.md' ! -name 'LICENSE' ! -name 'justfile' ! -name 'mkdocs.yml' \
      ! -name '.gitignore' ! -name 'test_data_*' \
      ! -name 'sm_crypto_bench_result.txt' \
      | grep -v '^\.$' || true)
    if [ -n "$illegal" ]; then
      echo "::error::根目录存在非法文件（铁律 28），必须归位到 scripts/、scripts/archive/、sbom/、tests/fixtures/："
      echo "$illegal"
      exit 1
    fi
```

**关键禁止**：
- 禁止把 `test_art_debug.rs`、`xxx_debug.exe` 等调试脚本/二进制丢根目录
- 禁止把 `_fix_xxx.py` 等一次性补丁丢根目录（即使文件名加 `_` 前缀也不行）
- 禁止把 `saga_journal_5.jsonl` 等运行时日志入库根目录（已被 `.gitignore` 拦截）
- 禁止把 `cov_output.txt`、`llvm-cov-report.txt` 等工具输出丢根目录

### 铁律 29 详解：测试闭环完整性强制

**触发背景（2026-06-29 诊断）**：项目设计了完整的四阶段测试 skill（coverage → test-quality-hardening → mutation-testing-runner → fuzz-harness-builder），但实际执行中，测试 agent 普遍只走完阶段 1（覆盖率补充）就标记完成。9642 个测试中 57% 是 coverage 类 happy-path 测试，proptest 不变量测试占比仅 17%，fuzz 完全缺失。100% 覆盖率 ≠ 安全，happy-path 全绿 ≠ 无 bug——断裂点在于没有铁律强制 agent 走完后续阶段。

**原则**：覆盖率达标只是起点，不是终点。

**四阶段闭环**（顺序执行，不可跳过）：

| 阶段 | skill（`.trae/skills/`） | 职责 | 强制模块 |
|------|--------------------------|------|---------|
| 1 广度补充 | coverage-driven / 手动 | 补 0%/<100% 模块覆盖率 | 全部 |
| 2 深度加固 | test-quality-hardening | proptest 不变量 ≥3 + 边界 + 错误路径 + KAT | 全部 |
| 3 变异验证 | mutation-testing-runner | cargo-mutants 改源码，验证测试真能抓 bug | protocol/*（运算符密集代码） |
| 4 模糊测试 | fuzz-harness-builder | cargo-fuzz 随机输入找 crash/panic | protocol/* 解析器 |

**模块路由规则**：

| 模块路径 | 必走阶段 | 理由 |
|---------|---------|------|
| `crypto/*` | 1 + 2（含 KAT + proptest ≥3） | 密码学 bug 代价最高；**豁免阶段 3**（cargo-mutants 对 Fp2/U256 自定义类型方法调用无效，49/49 unviable；proptest 群律不变量提供等价或更强的验证） |
| `protocol/*`（解析器/校验器） | 1 + 2 + 3 + 4 | 外部输入入口，攻击面 |
| `storage/*`（核心数据结构） | 1 + 2（+ 3 可选） | 数据完整性 |
| `config/*`、`ffi/*` | 1（阶段 2 可选） | 逻辑简单 |

**crypto 豁免阶段 3 的依据**（2026-06-29 实测）：cargo-mutants 27.1.0 对 `src/crypto/sm9/g2.rs` 产生 49 个变异，全部 unviable（编译失败）。原因是密码学代码大量使用 `Fp2::mul_mod()`/`U256::add_mod()` 等方法调用，cargo-mutants 默认变异器只替换算术运算符（`+`→`-`）和常量，对方法调用无能为力。proptest 群律不变量（结合律/交换律/逆元律/闭包性）从数学层面提供了比变异测试更强的验证。

**触发机制**：测试 agent 完成阶段 1（覆盖率达标）后，**不是结束**，而是依次调用对应阶段的项目级 skill。调用方式：读取 `.trae/skills/<skill-name>/SKILL.md` 并按其流程执行。

**完成标记规则**（test-willing.md）：
- 标记 `✅ 已完成` 前，必须附上走过的阶段（如"阶段 1-2 完成"）
- 只完成阶段 1 的，标记 `覆盖率达标，待加固`，**禁止标记 ✅ 已完成**
- `protocol/*` 阶段 3 mutation score < 90% 的，禁止标记完成
- 阶段 4 发现 crash 未修复的 protocol 模块，禁止标记完成

**各阶段核心动作速查**：

| 阶段 | 必做项 | 验证标准 |
|------|--------|---------|
| 2 步骤 A | grep `let _` / `let _x`，消灭构造即覆盖 | 无"构造即覆盖"测试 |
| 2 步骤 B | 补边界：0/MAX/空/超界/溢出 | 每个 pub fn 边界覆盖 |
| 2 步骤 C | 补 proptest ≥3：roundtrip + 代数律 + never-panic | proptest! 块 ≥3 |
| 2 步骤 F | crypto 数学函数 KAT ≥2 组国标向量 | 对照 GB/T 标准附录 |
| 3 | cargo-mutants 变异，missed=0 | mutation score ≥90% |
| 4 | cargo-fuzz smoke run 60s，无 crash | crash 固化为回归测试 |

**CI 自动化**（`.github/workflows/ci.yml`，长期目标）：
```yaml
- name: Check test closure completeness (铁律 29)
  run: |
    # 扫描 test-willing.md，标记为"✅ 已完成"的 crypto/protocol 模块
    # 必须包含"阶段 2"或"阶段 1-3"等字样
    # 否则视为未走完闭环，阻断 PR
    grep '✅ 已完成' tests/test-willing.md | while read line; do
      echo "$line" | grep -qE '阶段 [2-4]' || {
        module=$(echo "$line" | awk '{print $2}')
        # 仅对 crypto/protocol 强制
        echo "$module" | grep -qE 'crypto/|protocol/' && {
          echo "::error::铁律 29 违规: $module 只完成阶段1，未走完测试闭环"
          exit 1
        }
      }
    done
```

**关键禁止**：
- 禁止只做覆盖率测试就标记 crypto/protocol 模块为"已完成"
- 禁止跳过 proptest 不变量测试（阶段 2 步骤 C）
- 禁止用 happy-path 测试替代变异验证（阶段 3）
- 禁止把"覆盖率 100%"等同于"测试完成"


## 测试命令
- 编译检查：`cargo check --lib`
- 运行测试：`cargo test --lib <module_name>`
- Clippy 检查（零容忍）：`cargo clippy --all-targets -- -D warnings`
- 格式化检查：`cargo fmt --check`
- 运行 benchmark：`cargo bench --bench pax_benchmark`
- 本地预检（铁律 18）：`just ci` 或 `bash scripts/pre-commit.sh`
- 代码重复检测（铁律 22）：`cargo duplicates --threshold 80 --min-lines 5 src/`

## Plan 验收原则
- 每个 Plan 都有独立的验收标准文档（`plans/planN.md`）
- 验收标准默认对标顶级开源项目
- 编译失败 = Plan 未完成（零容忍）
- Clippy warning = Plan 未完成（零容忍）
- 密码学代码必须有 KAT（Known Answer Test）
- 迁移功能必须有端到端测试
- 所有验收项必须有对应的 CI 自动化脚本（铁律 18）
- 错误信息必须满足 Display/Debug 分离（铁律 19）
- 配置系统必须支持环境变量覆盖（铁律 20）

## 技术债务与设计决策

> **技术债务文档**：[`docs/TECH_DEBT_DISCUSSION.md`](file:///d:/UGit/nnd-all/pks-db/docs/TECH_DEBT_DISCUSSION.md)
>
> 所有已知技术债务和设计决策类待议事项统一记录在技术债务讨论文档中。任何 AI 发现需要讨论/决策的问题（非 bug、非立即修复项）时，应追加到该文档对应分类下，而非直接修改代码或审计报告。

## 强制执行声明

> **本规则自 Plan 1（配置系统与错误处理）实施之日起强制执行。所有 CI 阻断、代码 Review 均以此为准。**
>
> 铁律 2/3/15/16/17/18/19/20/21/22/25/28/29 已同步到 CI 自动化检查脚本或项目级 skill，人眼 review 仅作补充，不作唯一保障。
>
> 铁律 21（注释密度，含原铁律 4）和 22（代码重复度）可通过 `cargo public-api` + `jscpd` 自动检测，Plan 7 CI 脚本必须包含这两项检查。
