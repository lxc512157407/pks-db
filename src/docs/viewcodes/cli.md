# cli 模块审核报告  2026-08-06  审核者: human  基线 commit: master

## 0. 范围与基线

- **审了**：`src/cli/main.rs`（7 行，薄包装）+ `src/cli/mod.rs`（227 行，生产逻辑）
- **没审**：`src/cli/*_tests.rs`（8 个测试文件，属测试代码）
- **基线**：master @ 当前工作区
- **核验方式**：逐行精读 + grep 交叉验证 `PksDb::open_path` / `flush` / `open_path` 错误链路径泄露

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| 退出码语义 | `mod.rs:24-35` | 0 成功 / 1 参数错误 / 2 执行失败，映射到 `std::process::ExitCode`，符合 CLI 工具惯例 |
| `friendly_io_err` | `mod.rs:207-214` | 将 `std::io::ErrorKind` 映射为中文友好提示，是"不暴露内部路径"原则的正确实现方向 |

## 2. 必须修（🔴）

**无。**

本模块不涉及数据一致性、安全注入或崩溃恢复等高风险逻辑。

## 3. 应该修（🟠）

**无。**

所有发现均为低风险文档/体验层问题，不影响数据正确性或可靠性。

## 4. 可以修（🟡）/ 暂不动（⚪）

### 🟡-1 错误链泄露内部绝对路径，违反模块级设计原则

**file:line**:
- `mod.rs:78-84`（`cmd_init` 调 `create_dir_all` + `open_path`）
- `mod.rs:111-117`（`cmd_exec` 调 `read_to_string`，此处使用 `json_filename` 已规避）
- `mod.rs:122-123`（`cmd_exec` 调 `PksDb::open_path`）
- `mod.rs:148-154`（`cmd_stats` 调 `PksDb::open_path`）

**现象**：
模块级注释 `mod.rs:9` 明确声明"错误信息用户友好（Display），不暴露内部文件路径"。但 `cmd_init` 与 `cmd_stats` 将 `PksDb::open_path` 的原始错误通过 `format!("打开数据库失败: {}", e)` 直接上抛。

`PksDb::open_path` → `PksDbBuilder::persistent(path).build()` → `BitcaskBackend::open_path(path)`（`src/storage/bitcask_backend/open.rs:216`）内部调用 `std::fs::create_dir_all(path)`，其错误为 `PksError::StorageError(format!("创建目录失败 {}: {}", path.display(), e))`，包含用户提供的绝对路径。

**验证门**：
- 反证尝试：grep `PksError::StorageError.*path.display` src/storage/bitcask_backend/open.rs → `:216-218` 确实拼接 `path.display()`。
- 反证尝试：grep `create_dir_all` src/storage/bitcask_backend/open.rs → 仅 `:216`，路径即数据库根目录。
- **反证失败，结论保留。**

**影响面**：🟡 低。仅错误路径暴露，不涉及数据安全或可用性。本地调试场景价值较高，生产部署路径通常已知。

**修复方向**：
- 在 `cmd_init` / `cmd_stats` 的 `open_path` 错误映射处，用 `friendly_io_err` 或正则剥离绝对路径，仅保留文件名/错误类型。
- 或在下层 `BitcaskBackend::open_path` 剥离路径，统一由 `PksError` kind 描述错误。

---

### 🟡-2 `cmd_stats` metrics 缺失字段静默归零（fail-open）

**file:line**:
- `mod.rs:180` `row.get("query_count").and_then(|v| v.as_u64()).unwrap_or(0)`
- `mod.rs:184` `row.get("error_count").and_then(|v| v.as_u64()).unwrap_or(0)`
- `mod.rs:190` `row.get("avg_latency_us").and_then(|v| v.as_u64()).unwrap_or(0)`

**现象**：
若 `Metrics` 操作返回的 `data` 为空、或首行缺少预期字段、或字段类型非 `Number`，三处统计指标全部显示为 `0`，且无任何警告。用户无法区分"确实零"还是"metrics 未初始化/返回异常"。

**验证门**：
- 反证尝试：grep `DsqpOperation::Metrics` src/ 查看实现返回 contract → `Metrics` 实现未在单测中强制保证字段存在。
- **反证失败，结论保留。**

**影响面**：🟡 低。运维观察场景下，全零输出可能掩盖配置错误或实现退化。

**修复方向**：
- 字段缺失时打印 `N/A` 或 `-`，或至少 `tracing::warn!` 记录字段缺失。

---

### 🟡-3 模块注释引用 AUDIT-SOP 未定义的"铁律 19"

**file:line**:
- `mod.rs:8` `//! 设计原则（对标铁律 19）：`

**现象**：
AUDIT-SOP §0 仅定义 7 条心智铁律，§3 为 12 个 bug 类别。项目文档中虽有 28 条工程铁律（`CONTRIBUTING.md:683`），但 AUDIT-SOP 并未建立"铁律 19 = Display/Debug 分离"的映射。审核以 AUDIT-SOP 为基线时，"对标铁律 19"属于无法独立复核的引用。

**验证门**：
- 反证尝试：grep "铁律 19" docs/AUDIT-SOP.md → 零命中。
- **反证失败，结论保留。**

**影响面**：🟡 低。仅注释误导，不影响运行时行为。但后续审核者可能误以为 AUDIT-SOP 包含该条款。

**修复方向**：
- 改为"对标项目工程铁律（Display/Debug 分离 + source 链）"或直接删除括号内引用。

---

### ⚪-1 `cmd_init` 输出文案不区分新建与已有数据库

**file:line**:
- `mod.rs:91` `println!("已初始化 PKS-DB 数据库: {}", path);`

**现象**：
无论 `PksDb::open_path` 是创建新数据库还是打开已有数据库，始终输出"已初始化"。语义上 `init` 子命令名暗示初始化，但代码实际为"open-or-create"。

**验证门**：
- 反证尝试：grep `list_tables` src/cli/mod.rs → `:92` 紧随其后，可区分空/非空，但代码未做判断。
- **反证失败，结论保留。**

**影响面**：⚪ 极低。用户体验瑕疵，无正确性影响。

**修复方向**：
- 根据 `db.list_tables().is_empty()` 输出"已初始化新数据库"或"已打开已有数据库"。

## 5. 系统性观察

- **CLI 是薄包装，核心逻辑在 lib**：符合 Plan 10 C1-C4 设计。三个子命令（init/exec/stats）职责清晰，无业务逻辑嵌套。
- **错误处理整体合规**：使用 `Result<(), CliError>` 统一错误分类，退出码映射正确。`friendly_io_err` 是正确模式，仅未覆盖到 `open_path` 链路的路径泄露。
- **无注入面**：`format!` 仅用于静态消息和子命令回显（`mod.rs:62`），不拼接 SQL/DSQP。
- **无资源泄漏**：`PksDb` 在函数作用域末尾 Drop，`flush` 已显式调用（`mod.rs:130`）。
- **无 tokio::spawn**：CLI 为同步阻塞模型，无 fire-and-forget 异步任务。

## 6. 优先级矩阵

| 编号 | 严重度 | 问题 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🟡-1 | 🟡 | 错误链路径泄露 | 10 分钟 | 中 | 无 |
| 🟡-2 | 🟡 | metrics 缺失字段归零 | 5 分钟 | 低 | 无 |
| 🟡-3 | 🟡 | 注释引用未定义铁律 19 | 2 分钟 | 低 | 无 |
| ⚪-1 | ⚪ | init 文案不区分新建/已有 | 5 分钟 | 低 | 无 |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟡-1 | `mod.rs:122` → `bitcask_backend/open.rs:216` | grep `create_dir_all` 与 `path.display()` 在错误格式化中的使用 | 推翻失败 → 保留 |
| 🟡-2 | `mod.rs:180` | 构造返回空 data 的 Metrics 响应 → 三处均为 0 且无日志 | 推翻失败 → 保留 |
| 🟡-3 | `mod.rs:8` | grep "铁律 19" docs/AUDIT-SOP.md → 零命中 | 推翻失败 → 保留 |
| ⚪-1 | `mod.rs:91` | grep `list_tables` src/cli/mod.rs → `:92` 可区分但未使用 | 推翻失败 → 保留 |
