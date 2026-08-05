# 2026-08-06 审计修复执行报告

> 执行基线：`a1450e89`（git pull 后）
> Plan：[20260806-fix-plan.md](20260806-fix-plan.md)
> **✅ 编译验证已通过**：`cargo check --lib` EXIT=0（19.41s），零 error；改动文件零 warning（85 个 pre-existing warning 与本批无关）。
>
> **验证环境说明**：本机装的是 VS 18 Insiders（MSVC 14.51），但 `.cargo/config.toml` 硬编码指向未安装的 VS2022（14.44.35207）。验证时临时改 config linker 指向 VS18 Insiders，**验证后已还原原值**（git status 不含 config.toml，环境零残留）。

---

## 执行结果汇总

| # | 项 | 状态 | 改动文件 | 风险 |
|---|----|------|---------|------|
| A1 | rtree enlargement/margin 死函数删除 | ✅ DONE | `geom.rs` | 零 |
| A2 | saga TransactionContext 死 struct 删除 | ✅ DONE | 删 `context.rs` + `saga/mod.rs` | 零 |
| A3 | Content-Disposition header 注入 | ✅ DONE | `export.rs` | 低 |
| A4 | AuditLogManager 接入 persist | ✅ DONE | `audit_log.rs` + `protocol/mod.rs` | 中 |
| A5 | hash_key 标注 deprecated | ✅ DONE | `migration_scheduler.rs` | 零 |
| B1 | 🔴-2 rotate 提交语义查证 | ✅ DONE（仅文档） | `20260806-fix-plan.md` | - |

**砍掉的项（plan C 节，负 ROI/需设计/无人值守不安全）**：learned_index 算法改动、replicate_batch 逻辑改动、from_seed KDF、conditions 接 Bloom、SM4-XTS 改名、planner tests、KG 双图、GraphStreamIndex 持久化、JOIN/2PC/Follower/PalfWal/DNS/IDOR/zone_map/approx_cache。

---

## 各项详情

### A1. rtree 死函数删除 — ✅ DONE
- **改动**：删 `Mbr::enlargement` + `Mbr::margin` 定义（`geom.rs:139,194`）+ 对应测试 `test_margin` 整个删；`test_area_and_enlargement` 拆为 `test_area`（保留 area 断言，删 enlargement 断言）
- **保留**：`area()`/`union()`/`overlap_enlargement()`（这些有别处调用或被 enlargement 之外的逻辑用）
- **验证**：`grep "\.enlargement(\|\.margin()" src/` = 0 残留；`grep "fn area\|fn union"` = 2（保留确认）
- **判据**：plan 五步树步骤1（无 split 实现，R*-split 导向字段无对等实现）→ 步骤5（锦上添花）→ 删除

### A2. saga TransactionContext 删除 — ✅ DONE
- **改动**：删整个 `src/storage/saga/context.rs`（struct + impl + 9 个测试）；`saga/mod.rs` 删 `pub mod context;` + `pub use context::TransactionContext;`
- **验证**：`grep "TransactionContext" src/` = 0 残留（之前确认仅 mod.rs pub use + 自身 tests 引用，零外部调用）
- **注意**：`saga` 模块本身**绝对没死**（`SagaExecutor`/`SagaStep`/`SagaJournalEntry` 大量被 executor/mcp/protocol 用），只这一个 struct 死

### A3. Content-Disposition 注入修复 — ✅ DONE
- **改动**：`export.rs` 两个导出端点（`/api/export/table` + `/api/export/query`）
  - import `hyper::header::HeaderValue`
  - table 导出：先 sanitize（`filter(!is_control && !='"' && !='\\')`）再 `HeaderValue::from_str`，失败兜底 `from_static("attachment; filename=\"export.bin\"")`
  - query 导出：`file_ext(format)` 虽是固定枚举无注入风险，但为一致性也用 HeaderValue 包一层
- **判据**：HeaderValue::from_str 会拒绝 `\r\n`/控制字符，从类型层杜绝 header 注入

### A4. AuditLogManager 接入 persist — ✅ DONE（最值钱项 + 修复死代码冒充）
- **发现额外问题**：`audit_log_persist.rs` 文件存在但**从未在 `protocol/mod.rs` 声明**（死代码冒充已修复，正是 SOP 类别1陷阱）。先加 `pub mod audit_log_persist;` 声明
- **改动**：
  - `audit_log.rs` `AuditLogManager` 加字段 `persistence: Option<AuditLogPersistence>`
  - `from_config(config)`：`config.enabled == true` 时构造 persistence；初始化失败 fail-open 降级内存 + warn
  - `audit()`：内存 push 后，若 persistence 在则 `append`，失败仅 warn（fail-open，不阻断已成功的业务）
  - `protocol/mod.rs` 加 `pub mod audit_log_persist;`
- **设计权衡（已写入代码注释）**：审计 fail-open（丢条目）比 fail-closed（已落盘操作报错致客户端误重试）对业务更安全
- **验证**：所有引用符号存在（`AuditEntry:13` pub、`PksError::Internal:113`、`PksResult` 别名）；引用路径 `crate::protocol::audit_log_persist::AuditLogPersistence` 正确

### A5. hash_key deprecated 标注 — ✅ DONE
- **改动**：`migration_scheduler.rs:550` `hash_key` 加 `#[deprecated(note="use stable_str_key...")]`；唯一调用处 `:251` 加 `#[allow(deprecated)]`
- **保留理由**（plan 修正后）：删除若旧数据残留会**静默漏删**（SOP 类别4 fail-open 风险），保留作幂等兜底更安全
- **验证**：`hash_key` 仅 `:251` 一处调用，已加 allow

### B1. 🔴-2 rotate 提交语义查证 — ✅ DONE（不降级，独立 PR）
- **结论**：🔴-2 **真实存在且有害，不能降级**
- **证据链**：compact 流程（`engine/mod.rs:252-338`）swap 空文件后磁盘变空，crash 在重插前 = L0 数据全丢；rotate（`pax_backend/backend_helpers.rs:329`）是独立路径，compact 不保证在 rotate 后跑
- **为什么不修**：write-ahead compaction + manifest 是独立大改，无人值守不安全
- **临时缓解建议**（留用户决策）：compact 前先调 `rotate_all_hot_to_cold()`，但这改变 compact 语义

---

## 改动文件清单（git 视角）

```
新建：
  docs/20260806-fix-plan.md
  docs/20260806-fix-report.md

修改：
  docs/20260805-todo.md          （昨日复核订正，非本批）
  src/doc/20260805-todo.md        （昨日复核订正，非本批）
  src/storage/rtree/geom.rs       （A1 删 enlargement/margin）
  src/storage/saga/mod.rs         （A2 删 context mod 声明）
  src/mcp/admin/export.rs         （A3 HeaderValue）
  src/protocol/audit_log.rs       （A4 接入 persistence）
  src/protocol/mod.rs             （A4 声明 audit_log_persist mod）
  src/datafusion/migration_scheduler.rs （A5 deprecated）

删除：
  src/storage/saga/context.rs     （A2）
```

---

## 待办（留用户睡醒定）

1. ~~**跑 `cargo check --lib`**~~：✅ 已完成（EXIT=0，零 error，改动文件零 warning）。
2. **🔴-2 compact crash 窗口**：独立 PR 立项（write-ahead compaction）。
3. **plan C 节跳过的 11+ 项**：需设计/安全评审/产品决策，见 plan 文档。
4. **learned_index 退化段（🟠#15）+ replicate_batch（🟡#8）**：被砍原因是"无编译验证时改算法风险高"，现编译环境已通，下次可补。

---

## 附：编译环境问题记录（供下次参考）

本机 `.cargo/config.toml` 第 8-9 行硬编码了 VS2022 Community 的 linker 路径（`14.44.35207`），但实际安装的是 VS 18 Insiders（`14.51.36231`）。要在此机器编译，需临时改 linker 指向：
```
C:/Program Files/Microsoft Visual Studio/18/Insiders/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64/link.exe
```
并在 cmd 下先 `call vcvars64.bat` 初始化 MSVC 环境（vcvars64.bat 在 `...\18\Insiders\VC\Auxiliary\Build\`）。
**未改 config.toml 的默认值**——因为另一台机器可能是 VS2022，留原值避免破坏那台的环境。
