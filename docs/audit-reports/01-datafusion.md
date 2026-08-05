# src/datafusion 模块审核报告

**日期**: 2026-08-04  
**审核者**: ZCode (自审 + 反证尝试)  
**基线 commit**: `14e094de0f8a343d70f465330a2cfa341886f7ab`  
**范围**: `src/datafusion/` 全部 15 个文件、9372 行（含测试），逐文件逐行  
**核验方式**: grep 锚定 + 源码亲读 + 反证尝试（单审自证伪，无第二人复核）

## 0. 审了什么

| 文件 | 行数 | 审法 |
|------|------|------|
| `copy_engine.rs` | 1106 | 全行读 |
| `mapping_engine.rs` | 1754 | 全行读 |
| `context.rs` | 589 | 全行读 |
| `migration_executor.rs` | 556 | 全行读 |
| `migration_tasks.rs` | 988 | 全行读 |
| `migration_scheduler.rs` | 593 | 全行读 |
| `verification.rs` | 1046 | 全行读 |
| `file_reader.rs` | 374 | 全行读 |
| `router.rs` | 804 | 全行读 |
| `arrow_conv.rs` | 495 | 全行读 |
| `foreign_provider.rs` | 293 | 全行读 |
| `pks_provider.rs` | 236 | 全行读 |
| `cache.rs` | 214 | 全行读 |
| `router_utils.rs` | 223 | 全行读 |
| `mod.rs` | 101 | 全行读 |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `CopyEngine` 表写锁 | `copy_engine.rs:263,544` | COPY FROM 获取 `acquire_write_lock`，防并发脏读（Bug 3 修复），正确 |
| `task_lock` per-task Mutex | `migration_tasks.rs:37-53` | 防进度回调与暂停/取消 TOCTOU 竞态，串行化 RMW。`unsafe transmute` 有 SAFETY 注释且 'static 成立。正确 |
| `stable_str_key` (SipHash) | `mapping_engine.rs:957-963` | 取代旧"字节求和"，anagram 不碰撞。有回归测试。正确 |
| `validate_condition` | `copy_engine.rs:85-116` | 拦截分号/注释/DDL 关键字 + DataFusion 解析层深层防护。设计合理 |
| `PksTableProvider` filter 下推 | `pks_provider.rs:130-155` | 同列多 filter 一律 Unsupported 交 DF 兜底（防 BETWEEN 丢条件）。正确 |
| `rollback_version` | `migration_tasks.rs:219-259` | 经 DataFusion 会话执行回滚脚本，有版本不存在/无脚本 的优雅处理 |

---

## 2. 必须修 (🔴)

无。所有发现均未达到"高影响且当前可达成"的标准。

---

## 3. 应该修 (🟠)

### 🟠-1: `force_save_template` 用旧"字节求和"哈希，anagram 名模板互相覆盖

**【现象】** `mapping_engine.rs:1184-1188`:
```rust
let key = template.name.bytes()
    .map(|b| b as i64)
    .fold(0i64, |acc, b| acc.wrapping_add(b));
storage.insert(SYS_MAPPING_TEMPLATES, key, values)
```
`record_template_use` → `force_save_template` 用**旧 wrapping_add** 写 key。而 `save_template`（`:1045`）、`load_template`（`:1062`）、`delete_template`（`:1117`）全用 `stable_str_key`（SipHash）。

**【根因】** `force_save_template` 是为了"绕过 save 保留旧 use_count"而另写的路径，复制粘贴时漏改了 key 算法。注释（`:1156`）说"save 内部又会读旧值，故采用强制写入路径"——但 save 在 `:1020` 先 load 再取 use_count，是可以正确传值的，`force_save_template` 完全多余。

**【影响面（当前可达）】** 用户保存模板 `"ab"` 和 `"ba"`（字节和均=195），对各自调用 `record_template_use`：
1. `"ab"` → force_save 写 key=195
2. `"ba"` → force_save 写 key=195（**覆盖 "ab"！**）
3. `load_template("ab")` → stable_str_key("ab") ≠ 195，快路径未命中 → scan 兜底也找不到（已被覆盖）
→ **模板数据丢失**

`load_template` 的 scan 兜底（`:1076`）救不了，因为行确实被覆盖了不是 key 不匹配。

**【反证尝试】** 尝试推翻"anagram 名会覆盖"：
- grep 确认 `force_save_template` 确实用 wrapping_add（`:1188`）而非 stable_str_key ✅
- grep 确认 `record_template_use` 只调 `force_save_template` 不调 `save_template`（`:1158`）✅
- 两个 anagram 名的 wrapping_add 相同（数学事实）✅
- storage.insert 是 upsert 语义（同 key 覆盖）✅
→ 推翻失败，保留 🟠

**【修复方向】** 删除 `force_save_template`，改 `record_template_use` 调 `save_template`（save 已保留旧 use_count，传更新后的值即可），或把 `:1188` 的 key 算法改为 `stable_str_key(&template.name)`。
**【工作量】** 10 分钟
**【副作用】** 无

---

### 🟠-2: `swap_to_local` 从未被生产代码调用（建好没接线）

**【现象】** `foreign_provider.rs:162` 定义了 `swap_to_local()`，grep 全仓调用点：
```
src/datafusion/foreign_provider.rs:19   // 注释
src/datafusion/foreign_provider.rs:124  // 文档注释
src/datafusion/router.rs:398            // 注释声称"已切换"
```
**无任何代码调用** `.swap_to_local(`。

**【根因】** `router.rs::spawn_background_localization`（`:206-211`）在后台复制完成后只改 `meta.localized = true`：
```rust
if let Ok(mut meta) = handle.write() {
    meta.localized = true;
    meta.last_copy_at = Some(...);
}
```
但**没有调用 `swap_to_local()` 把内部 provider 从外部源换成 PksTableProvider**。所以 `meta.localized = true` 但 catalog 里的 provider 还是外部源的——meta 与 provider 背离。

**【影响面】** 后台按需复制（路径B）完成后，下次查询该表：
- `route()` 检查 `meta.localized == true` → 走 DSQP 路径查 PKS 本地表 ✅（因为 `get_foreign_table_meta` 返回 localized=true）
- 但如果 DSQP 转译失败，回退 DataFusion → `ctx.sql()` → scan ForeignTableProvider → 内部 provider 还是**外部源**，查的是外部而非本地 → 用户以为已本地化但实际查外部

→ 当前影响有限（DSQP 路径对简单查询通常成功），但给"已本地化"的假象。

**【反证尝试】** 尝试推翻"swap_to_local 从未调用"：
- `rg "swap_to_local" src/` 全仓仅 4 处，全是定义/注释/文档 → 无 `.swap_to_local(` 调用 ✅
→ 推翻失败，保留 🟠

**【修复方向】** `spawn_background_localization` 成功后获取 ForeignTableProvider 句柄并调 `swap_to_local(PksTableProvider::new(...))`。或在 context 层增加 swap 接口。
**【工作量】** 30 分钟
**【副作用】** 需处理 catalog 中 provider 替换的线程安全

---

### 🟠-3: `apply_mapping` / `apply_mapping_with_defaults` 从未被生产代码调用（死代码带 bug）

**【现象】** grep 全仓 `apply_mapping` 调用点：
```
src/datafusion/mod.rs:50    // pub use 重导出
src/datafusion/mapping_engine.rs:652  // 注释引用
src/datafusion/mapping_engine.rs:762  // 注释引用
```
**无任何代码调用** `apply_mapping(` 或 `apply_mapping_with_defaults(`。

**【根因】** `CopyEngine` 直接用 `record_batches_to_rows_map`（`:771`）转行，不经过 `apply_mapping`。整个映射转换路径（`infer` → `apply_mapping`）是断的：`infer` 的结果只是给前端展示风险，实际写入不做字段转换。

**【死代码中的 bug】** `convert_timestamp_to_millis`（`:657-684`）：非 TimestampSecond 输入全填 `Some(0)`（`:679`），静默数据损坏。`cast_to_utf8`（`:803-806`）：cast 失败返回未转换的原数组（`:805`），类型不匹配但静默继续。

**【影响面】** 当前不可达，不造成损害。但给"有字段转换能力"的假象。

**【反证尝试】** 尝试推翻"从未调用"：
- `rg "apply_mapping" src/ --type rust` → 仅 mod.rs 重导出 + mapping_engine.rs 自身注释 ✅
→ 推翻失败，保留 🟠

**【修复方向】** 要么删除死代码（含 `convert_timestamp_to_millis` / `cast_to_utf8` / `fill_default`），要么在 CopyEngine 写入前接上 `apply_mapping`。
**【工作量】** 删=5分钟 / 接线=2小时
**【副作用】** 接线需改 CopyEngine 数据流

---

### 🟠-4: `copy_with_progress` 缺少 `validate_condition`（注入面不一致）

**【现象】** 两个复制入口对 condition 的校验不一致：
- `copy_cancellable`（`:296`）：**有** `validate_condition(condition)?`
- `copy_with_progress`（`:577`）：**无** validate_condition，直接 `format!("SELECT * FROM {} WHERE {}", external_table, condition)`

**【根因】** `copy_with_progress` 是早期实现，`copy_cancellable` 后来增加续传时才加了校验，漏补到旧入口。

**【影响面（铁律2 全链分析）】** 调用链：
- `copy()` → `copy_with_progress()`（**无校验**）
- `router.rs::localize_external_table`（`:131`）→ `copy_where()` → `copy()` → `copy_with_progress()`
- `router.rs::spawn_background_localization`（`:196`）→ `copy_where()` → `copy()` → `copy_with_progress()`

condition 来源：`extract_where_clause(sql)`（`router_utils.rs:168`）从用户 SQL 解析 WHERE 子句 → **用户可控**。

**全链三问**：
1. 输入用户可控？✅（SQL WHERE 子句）
2. 各层放行？DataFusion 解析层拒绝多语句 ✅/部分
3. sink 能造成声明危害？DataFusion 解析层拒绝多语句，目标表在 catalog，DROP 够不着 → **不可利用 DROP/多语句**

→ 定级 🟠（理论注入面，非可利用漏洞），而非 🔴。

**【反证尝试】** 尝试推翻"copy_with_progress 缺校验"：
- 读 `:531-663` copy_with_progress 全文，无 `validate_condition` 调用 ✅
- 读 `:251-442` copy_cancellable，`:296` 有 `validate_condition(condition)?` ✅
→ 推翻失败，保留 🟠

**【修复方向】** 在 `copy_with_progress` 的 `:577` 前加 `validate_condition(condition)?;`。
**【工作量】** 1 分钟
**【副作用】** 无

---

### 🟠-5: `notify_webhook` 无 SSRF 校验

**【现象】** `migration_scheduler.rs:199-214`：直接 `reqwest::Client::new().post(url)` 向用户指定的 `notify_url` 发请求，无任何内网/回环/云元数据地址校验。

**【根因】** 项目有 `net_guard::validate_safe_url`（被 embedding 插件使用），但 scheduler 的 webhook 路径未接入。

**【影响面】** 用户创建调度规则时可指定 `notify_url`，规则触发后服务端主动向该 URL 发 POST → SSRF：
- 探测内网（`http://10.0.0.1:8080/`）
- 访问云元数据（`http://169.254.169.254/...`）

**【反证尝试】** 尝试推翻"无 SSRF 校验"：
- `rg "validate.*url\|validate.*conn\|net_guard\|ssrf" src/datafusion/migration_scheduler.rs` → 空 ✅
- `rg "notify_webhook" src/` → 定义在 `:199`，调用在 `:446` ✅
→ 推翻失败，保留 🟠

**【修复方向】** `notify_webhook` 前调 `crate::net_guard::validate_safe_url(url)?`。
**【工作量】** 5 分钟
**【副作用】** 无

---

### 🟠-6: `task_key` / `hash_key` 仍用旧 wrapping_add 哈希

**【现象】** `migration_tasks.rs:691-693`:
```rust
fn task_key(task_id: &str) -> i64 {
    task_id.bytes().map(|b| b as i64).fold(0i64, |a, b| a.wrapping_add(b))
}
```
`migration_scheduler.rs:455-457`:
```rust
fn hash_key(s: &str) -> i64 {
    s.bytes().map(|b| b as i64).fold(0i64, |a, b| a.wrapping_add(b))
}
```
两处都用旧 wrapping_add。`__migration_tasks` 和 `__migration_schedules` 有 `migrate_task_keys` 迁移函数，但迁移后新写入仍用 wrapping_add。

**【影响面】**
- `__migration_tasks`：`create_task`（`:552`）用 `task_key` 写。如果两个 task_id 是 anagram（实际 task_id 含时间戳+计数器，碰撞概率极低），后写的覆盖先写的。`get_task` 用 scan 兜底能找到。**实际碰撞概率极低**因 task_id 格式为 `task_<14位时间戳>_<计数器>`。
- `__migration_schedules`：`create_schedule`（`:134`）用 `hash_key`。rule_id 是用户自定义的，anagram 碰撞概率比 task_id 高。
- 性能：每次 `ensure_migration_tasks_table` → `migrate_task_keys` 会尝试迁移所有行（因 wrapping_add key ≠ stable_str_key），但迁移后下次写入又用 wrapping_add → 行在两个 key 间弹跳，ensure_* 每次 O(N) 迁移。

**【反证尝试】** 尝试推翻"每次 ensure 都触发迁移"：
- `migrate_task_keys`（`:479-503`）：`if row.key != new_key { insert + delete }`
- `create_task` 用 `task_key`（wrapping_add）写
- 下次 `ensure_migration_tasks_table` → scan → 对每行 `stable_str_key(task_id)` ≠ `task_key(task_id)` → 触发迁移
→ 确认每次 ensure 都做无用迁移，推翻失败。性能影响真实存在。

**【修复方向】** 把 `task_key` 和 `hash_key` 改为调 `stable_str_key`。删除 `migrate_task_keys` / `migrate_version_keys`（迁移已由版本升级完成，或保留做一次性兼容）。
**【工作量】** 15 分钟
**【副作用】** 需测试旧数据兼容

---

## 4. 可以修 (🟡) / 暂不动 (⚪)

| # | file:line | 问题 | 级别 |
|---|-----------|------|------|
| 🟡-1 | `copy_engine.rs:790-792` | `PERF_ENCRYPT_KEY` / `PERF_ENCRYPT_IV` 硬编码固定值。注释说"生产环境应从配置获取"但从未改。固定 IV 使 CBC 模式同明文→同密文，丧失语义安全。且 `enable_encryption` 默认 false，当前不可达。 | 🟡 |
| 🟡-2 | `copy_engine.rs:303-306` | `count_source_rows(...).unwrap_or(0)` — COUNT 失败静默回退到 0，前端显示"-"。注释说如此设计，但 0 会被当作"未知"还是"0行"？`copy_with_progress` 的 `:655` 用 `if source_row_count > 0` 判断，0 时回退到 total_rows → 行为正确。 | 🟡 |
| 🟡-3 | `copy_engine.rs:368` | 负数主键公式 `-(i as i64 + skipped + written + 1)` — SOP 铁律6 分析过：位置确定性（start_offset 折进 skipped），重试不变。仅源行序变化时错（与跳过逻辑同根因）。正确，暂不动。 | ⚪ |
| 🟡-4 | `mapping_engine.rs:547` | `parse_arrow_type("Decimal256...") => Decimal128(38,10)` — Decimal256 被降级为 Decimal128，精度可能丢失。但 `apply_mapping` 是死代码（🟠-3），当前不可达。 | 🟡 |
| 🟡-5 | `migration_executor.rs:56-58` | 注释段"对 SQL 标识符做标准双引号转义"与下文"探测外部表总行数"标题错位，残留的注释碎片。纯文档问题。 | ⚪ |
| 🟡-6 | `context.rs:124` | `df.collect().await` — SOP 铁律4 确认这是 `DataFrame::collect()`（DataFusion 执行收集），非 `hyper::Body::collect()`。全量物化进内存。但 DataFusion 自身分批，且这是 DataFusion 的标准用法，非本项目 bug。 | ⚪ |
| 🟡-7 | `router.rs:313-362` | `extract_sql_pattern` 手写 SQL 模式提取（数字/字符串替换为占位符），不处理转义引号、注释、十六进制等边界。模式缓存可能把不同 SQL 映射到同一模式 → 缓存错误 AST。风险较低（AST 缓存只影响性能，不影响正确性——execute 仍会正确解析）。 | 🟡 |
| 🟡-8 | `migration_tasks.rs:42-52` | `task_lock` 用 `unsafe transmute` 把 `&Mutex` 提升为 `&'static Mutex`。SAFETY 注释成立（TASK_LOCKS 是 Lazy 静态变量永不删除），但 `unsafe` 是维护负担。可改用 `dashmap::entry` + `Arc<Mutex>` 避免 unsafe。 | 🟡 |
| 🟡-9 | `migration_scheduler.rs:402` | `retry_backoff * (1u64 << (attempt - 1))` — `attempt` 是 usize，如果 `max_retries` 很大（如 >63），`1u64 << 62` 会 panic（shift overflow）。实际 max_retries 通常 ≤5，不影响。 | 🟡 |
| ⚪-1 | `verification.rs:806-855` | `compare_values` 函数完整实现了逐值比对逻辑，但 `sample_comparison`（`:648`）改用了 multiset 集合比对，不调用 `compare_values`。`compare_values` 仅在测试中使用（`:987-1022`）。死代码但不影响正确性。 | ⚪ |

---

## 5. 系统性观察（上帝视角）

### 5.1 "建好没接线"清单（类别1）
| 组件 | file:line | 状态 |
|------|-----------|------|
| `swap_to_local()` | `foreign_provider.rs:162` | 有完整实现+测试，生产从不调用 |
| `apply_mapping()` / `apply_mapping_with_defaults()` | `mapping_engine.rs:591,763` | 有完整实现+测试，生产从不调用 |
| `force_save_template()` | `mapping_engine.rs:1162` | 被调用（record_template_use），但应被删除（save_template 已覆盖需求） |
| `convert_timestamp_to_millis()` 内的 bug | `mapping_engine.rs:679` | 死代码中的静默损坏 |
| `IdempotencyCache` | `protocol/idempotency_cache.rs` | 有界 moka+TTL+LRU，生产从不引用（在 protocol 模块审计中确认） |

### 5.2 "逻辑对物理没兑现"
- 无 fsync 相关问题在 datafusion 模块内（持久化委托给 storage 模块）
- `copy_with_progress` 注释（`:529`）说"防 OOM"但 `df.collect().await`（经 `context.rs:124`）全量物化 RecordBatch 进内存 → `batch_size` 只控写入批次不控读取批次。**batch_size 不下推到读取侧**。这是 SOP 类别3（假流式）。但 DataFusion 自身有内存管理（streaming execution），非纯 PKS bug。

### 5.3 "哈希碰撞"残留
`__mapping_templates` / `__migration_tasks` / `__migration_schedules` / `__migration_versions` 四张系统表中，读路径全做了 O(1) 点查 + scan 兜底（正确），但**写路径**有三处仍用 wrapping_add（🟠-1 force_save_template / 🟠-6 task_key+hash_key），导致：
- 迁移函数每次触发做无用功
- anagram 名碰撞风险（templates 严重，tasks/schedules 低）

---

## 6. 优先级矩阵

| # | 问题 | 必要性 | 工作量 | 依赖 | ROI |
|---|------|--------|--------|------|-----|
| 🟠-1 | force_save_template 哈希不一致 | 高（数据丢失） | 10min | 无 | ⭐⭐⭐ |
| 🟠-4 | copy_with_progress 缺 validate_condition | 中（注入面） | 1min | 无 | ⭐⭐⭐ |
| 🟠-5 | notify_webhook 无 SSRF | 中（安全） | 5min | 无 | ⭐⭐⭐ |
| 🟠-6 | task_key/hash_key wrapping_add | 中（性能+碰撞） | 15min | 无 | ⭐⭐ |
| 🟠-2 | swap_to_local 未接线 | 中（假象） | 30min | 无 | ⭐⭐ |
| 🟠-3 | apply_mapping 死代码 | 低（假象） | 5min（删） | 无 | ⭐ |

---

## 附：反证尝试记录（强制）

| 结论编号 | file:line | 反证动作（具体） | 结果 |
|----------|-----------|-----------------|------|
| 🟠-1 | `mapping_engine.rs:1188` | grep `force_save_template` 调用链 → `record_template_use:1158` 确认调它；`:1188` 确认 wrapping_add；与 `:1045` save_template 的 stable_str_key 对比 | 推翻失败 → 保留 |
| 🟠-2 | `foreign_provider.rs:162` | `rg "swap_to_local" src/` 全仓仅 4 处（定义+注释），无 `.swap_to_local(` 调用 | 推翻失败 → 保留 |
| 🟠-3 | `mapping_engine.rs:591` | `rg "apply_mapping" src/` 仅 mod.rs 重导出 + 自身注释，无调用 | 推翻失败 → 保留 |
| 🟠-4 | `copy_engine.rs:577` vs `:296` | 读 copy_with_progress 全文无 validate_condition；读 copy_cancellable :296 有 | 推翻失败 → 保留；铁律2 全链：DF 拒多语句→降 🟠 非 🔴 |
| 🟠-5 | `migration_scheduler.rs:199` | `rg "validate.*url\|net_guard" migration_scheduler.rs` → 空 | 推翻失败 → 保留 |
| 🟠-6 | `migration_tasks.rs:692` | 读 task_key 定义确认 wrapping_add；读 migrate_task_keys 确认每次 ensure 迁移 | 推翻失败 → 保留 |
| 🟡-3 | `copy_engine.rs:368` | 代入 start_offset=5, i=0, skipped=5, written=0 → key=-(0+5+0+1)=-6；重试 start_offset=5 → 同 → 位置确定 | 推翻成功 → 降为 ⚪（正确代码） |

## 7. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `mapping_engine.rs:1177` → `stable_str_key()` |
| 🟠-2 | should-fix | ✅ FIXED | `router.rs:250` → `swap_to_local()` 接入 copy_where |
| 🟠-3 | should-fix | ⚠️ PARTIAL | `apply_mapping_with_defaults` 已接入 copy_cancellable；`apply_mapping` 仍无生产调用 |
| 🟠-4 | should-fix | ✅ FIXED | `copy_engine.rs:687` → `validate_condition()` 已添加 |
| 🟠-5 | should-fix | ✅ FIXED | `migration_scheduler.rs:207` → `validate_safe_url()` |
| 🟠-6 | should-fix | ⚠️ PARTIAL | `task_key` → stable_str_key；`hash_key` 残留为 delete_schedule 兼容旧数据 |
