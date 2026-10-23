# Plan25 B2-2 — i18n S2 串英文化盘点（执行清单）

> 状态：✅ 盘点完成（2026-08-21），执行未启动 → 终验注记（2026-09-24）：执行实际已随 plan25 B2-2 各批完成（`src/i18n/zh_CN.tsv` 现 1068 行，超出母文档回填口径 904），本文转为**存档底稿**，勿据「未启动」再施工。
> 前置：S1（`PksError::code()`，已编译验证未提交）入库后再动串——先码后串，两个变更集不混。
> 上游设计：[`docs/i18n-design.md`](../i18n-design.md)（方案 A：英文源码串 = msgid + 错误码 + zh_CN 目录）。

## 1. 口径（可复现）

基线数字 510 的口径 = **src 非测试文件中的 `format!("中文…")` 单行串**。复现命令：

```bash
grep -rIn 'format!("[^"]*[一-龥]' src/ --include='*.rs' \
  | grep -viE 'test|bench|demo|fuzz|repro|bug_hunt|debug'
```

本次复算 **488 处 / 113 文件**（与 510 的差 = 文件名排除模式的边界，非实质变化）。
设计文档已注明：多行格式串未计，实际更多；`panic!`/`.expect()` 计为次要类别（见 §2）。

## 2. 总量与类别

| 类别 | 处数 | 处置 |
|:---|:---|:---|
| `format!("中文")` 单行 | 488 | S2 主对象 |
| `.expect("中文")` | 142 | 随批顺带英文化（panic 消息，不进 zh_CN 目录也可——拍板项） |
| `panic!("中文")` | 18 | 同上 |

## 3. 域归属与批次（488 处分布）

| 域 | 处数 | 批次 | 备注 |
|:---|:---|:---|:---|
| `src/executor` | 141 | S2-1 | 最大域；spatial_ops/backup/actuate 为主 |
| `src/storage` | 81 | S2-2 | 含 txn_journal 9、pax_backend 9、graph_store/persist 13 |
| `src/plugin` | 54 | S2-3 | 集中在 embedding_impl/{tongyi,volcengine,ollama,cohere}（API 客户端错误） |
| `src/datafusion` | 53 | S2-4 | verification 12、pks_provider 12、router/context/migration_scheduler |
| `src/mcp` | **47** | **defer** | 同事 WIP 域（registry/admin import/export），解禁前禁触 |
| `src/distributed` | 39 | S2-5 | runtime/replication/shard_split/remote_backend/state_machine |
| `src/sql_compat` | 32 | S2-5 | spatial_functions 13、mod 10 |
| 其余（engine 9 / cli 9 / protocol 8 / config 3 / auth 3 / crypto 2 / 根文件 5 / hooks 1 / entity 1） | 41 | S2-6 | 长尾收尾批 |

净可执行（mcp 除外）：**441 处**。

### Top 文件（≥9 处）

| 处数 | 文件 |
|---:|:---|
| 17 | plugin/embedding_impl/tongyi.rs |
| 13 | storage/graph_store/persist.rs、sql_compat/spatial_functions.rs、mcp/admin/import.rs*、mcp/admin/export.rs*、executor/spatial_ops/ops.rs、executor/backup_v3_sections.rs |
| 12 | executor/graph_query.rs、executor/backup_ops.rs、datafusion/verification.rs、datafusion/pks_provider.rs |
| 10 | sql_compat/mod.rs |
| 9 | executor/actuate_helpers.rs、storage/pax_backend/backend_impl.rs、storage/bitcask_backend/txn_journal.rs、plugin/embedding_impl/{volcengine,ollama,cohere}.rs、distributed/remote_backend.rs、cli/mod.rs |

（* = mcp 域，defer）

## 4. 为什么 14822 ≠ 488（排除项说明）

全字面量口径下 src 共 14822 行含中文串，其中绝大多数**不是翻译对象**：

- **tokenizer 中文字符表**（char_util.rs 79 处、adaptive.rs 42 处）——是数据（分词字符区间映射），不是消息，**永不迁移**；
- **bughunt/debug 死文件**（round40_aggressive_bug_hunt.rs、crypto_field_bug_hunt.rs 等）——零编译路径，随 B2-1 处置，不随 S2；
- **测试文件**（`*_test.rs`、tests/ 目录）——测试断言中文随 S3（断言改错误码）处理，不进 zh_CN 目录；
- 注释（含审计处置注释，铁律 9 要求保留原样）。

## 5. 执行配方（每批工序）

1. `grep` 出该批 file:line 清单（按 §3 域过滤）；
2. 逐条人工翻译（非机械 sed——占位符 `{}` 顺序、术语与 i18n-design §msgid 规范一致：英文串即 msgid 唯一键）；
3. 同批生成 zh_CN 目录条目：`msgid` = 新英文串，`msgstr` = 原中文串（迁移前原文直接成为翻译，zh_CN 显示不变）；
4. `cargo check --lib`（CARGO_BUILD_JOBS=4，等排空窗口）；
5. 批内冒烟：错误路径触发一条，确认 zh_CN locale 下显示与迁移前一致（设计 §S2 验收）。

## 6. 前置条件与验收

**前置**：① S1 入库；② `src/mcp` 解禁（同事 WIP 落地）；③ 构建排空窗口（动文件前双查）。

**验收**：own 域复跑 §1 命令归零（mcp 批除外）；zh_CN 目录条目数 ≥ 迁移串数；S4 CI 门禁（目录完整性 + 无中文字面量 + 码唯一性）随后跟上。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-common/src/i18n/mod.rs:1`
  - `crates/pks-common/src/i18n/zh_CN.tsv:1`
  - `crates/pks-common/tests/i18n_catalog_sync.rs:1`
- **登记册 note**：plan25 子文档 盘点+执行完成(zh_CN.tsv 1068行);转存档底稿
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

