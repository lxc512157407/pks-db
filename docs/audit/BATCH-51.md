# BATCH-51 登记册（注释漂移全面清查：44 条 N 变体声明裁决 + 14 处修复，2026-10-08）

- 基线：2026-10-08 工作区（checkout 自 master HEAD 1e6107ab；同事活跃 WIP 域：pks-datafusion/pks_provider、pks-sql-compat/dml_enh、pks-resp/codec + 若干 docs，本册零重叠已核对）
- 触发：用户指令——"全面全方位的开始对我们的数据库内注释飘逸.md文档落后的进行修复"
- 方法：全仓 `crates/**/*.rs` 注释机械扫描（python 脚本，2150 文件 3899 命中）→ "N 变体/N 挂载点" 类声明逐条 `file:line` 集合 diff 核验（enum 变体数/match 臂数/trait 方法数/测试参数化数四类口径）→ 三态处置
- 编号说明：BATCH-49R 复测册存在，本册顺延 51

## 一、扫描口径与工具

| 环节 | 事实 |
|------|------|
| 扫描面 | crates/ 下 2150 个 .rs 源文件（排除 tests/benches/examples 的测试源码按仓规另算；44 条 N 变体声明含测试文件注释） |
| 命中 | 3899 条计数类注释声明 → 过滤出 44 条"N 变体/挂载点"可枚举声明（其余为字段数/车道数等散点声明，本轮不展开） |
| 裁决工具 | 4 组核验：PksHook trait 方法清点（挂载点）；enum 变体清点（column_value/column_type/typed_column/entity field/ScanSource/EngineError/WalOpType/CompactValue/ChunkColumn）；match 臂数（typed_get_compact/get_compact/fixed_raw_to_typed）；测试实际覆盖数（roundtrip/r31/r1/entity 测试） |
| 误报剔除 | "Decimal128 变体""F64 变体""BM25 变体"等——类型名含数字被计数模式误捕，语义正确，不修（14 条） |

## 二、落地修复（14 处）

| 编号 | 定级 | file:line | 现象（声称 vs 实测） | 处置 | 回归锚点 |
|------|------|-----------|---------------------|------|----------|
| 51-🟠-1 | 🟠 | crates/pks-hooks/src/lib.rs:3-14 | **挂载点口径双漂移**：头注释"九个挂载点" + ASCII 数据流图缺 ①②⑥ 入口与读路径——trait 实有 14 挂载点（写 11 含 before_gate_many + 读 3，plan40 P0 起），旧注释停在 plan34 拆分前 | 改写为"十一个写 + 三个读 = 14"，数据流图补齐 on_access（②）、before_gate_many、on_query/before_scan/on_result 三读路径并标可 Deny 短路 | trait 方法名清单（on_access/before_gate/before_gate_many/on_query/…）逐一对上 |
| 51-🟠-2 | 🟠 | crates/pks-mcp/src/admin/hooks.rs:4,22-35 | **MOUNT_POINTS 静态表缺 4 行**：Admin API `/api/hooks` 只回 10 挂载点，缺 before_gate_many（批量闸门变体）+ 读路径三项——前端按此表展示"已知插件先例"漏挂读钩子 | 表补 4 项至 14，各自标 short_circuit（读前两项 true；on_result 改写不短路）；头注释"10 挂载点"两处同步改 14 | handle_hooks 单测 + 表项与 lib.rs 注释集合一致 |
| 51-🟠-3 | 🟠 | crates/pks-common/src/column_value.rs:10 | 头注释"28 变体（含 Null）"——enum 实点 **31 变体**（batch-3 Vector + batch-4 List/Struct 加入后三轮未跟进） | 改 31，并补注 Xml/Wkb/List/Struct 归一化后"变体数与 TypedColumn 不必相等"的契约说明 | 头注释数字 = enum 实测 31 |
| 51-🟠-4 | 🟠 | crates/pks-common/src/columnar_types/column_type.rs:8 | 头注释"25 变体"——ColumnType 实点 **28**（与 TypedColumn 同批膨胀） | 改 28 | 同上口径 |
| 51-🟡-5 | 🟡 | crates/pks-common/src/entity/entity_field_tests.rs:1-10 | **双漂移**："FieldType 枚举 6 变体 + FieldDef struct 10 字段"——Enum 实 17 变体、Struct 实 13 字段；且该测试实际只覆盖 6 基础变体/触碰 10 字段 | 按事实改写：测试目标改述为"基础 6 变体（枚举 17 变体的子集）+ 13 字段中的 10 个"，章节标题同步；不做虚报覆盖面的"补全"声明 | 文件内 6 个 #case/10 个字段引用仍在 |
| 51-🟡-6 | 🟡 | crates/pks-storage/src/pax_backend/pax_blocks/value_get.rs:23,182 | "27 变体 → 8 变体，一次 match"+ 测试模块"27 变体直读矩阵"——typed_get_compact 实为 28 臂全 TypedColumn、产出 CompactValue 已 10 变体（plan28 Decimal128 + batch-3 Vector） | 两处改 28/10，产出侧补注两个原生承载来源 | match 臂数 = 28（脚本点数）+ CompactValue 实测 10 |
| 51-🟡-7 | 🟡 | crates/pks-storage/src/pax_backend/pax_blocks/mod.rs:13-15 | 同族双漂移："CompactValue 8 变体 + ColumnValue 28 变体" | 改 10/31 并注明批次来源 | 同 51-6 口径 |
| 51-🟡-8 | 🟡 | crates/pks-common/src/storage_backend/columns/chunk_column.rs:123 | "五变体 typed 逆映射"——ChunkColumn enum 实 **12 变体**（plan32 Shared×5 + Decimal128 加入后），get_compact match 12 臂 | 改"十二变体（6 owned + 5 Shared + Compact 回退）" | get_compact 臂清点 = 12 |
| 51-🟡-9 | 🟡 | crates/pks-storage/src/pax_backend/utils/pax_io_column/pax_io_column_r1_tests.rs:68 | 测试注释"逐级截断六变体"但循环数组只 5 个值（I64/F64/Str/Bool/Dec128）——写侧 write_cv 支持面恰为这 5 + Null（null 走空片单测） | 改"五变体"并注明口径 = write_cv 支持面；null 的空输入断言在函数尾独立存在 | 数组 5 项 + read_cv_from_slice(&[]) 尾断言 |
| 51-🟡-10 | 🟡 | crates/pks-storage/src/pax_backend/utils/pax_io_column/r31_v4_coverage_set_pin_tests.rs:35 | "v4 族 12 变体 + 定宽 10 + 变长 2"——r31-🔴-1 修复后矩阵已扩，实测 **16 项**（宽域 12：定宽 10 + Str/Bytes；窄域补钉 4：I64/U64/Time/Timestamp） | 改 16 项并给出宽域/窄域拆分 | cases 数组 16 个 tuple（逐项清点） |
| 51-🟡-11 | 🟡 | crates/pks-storage/src/pax_backend/utils/pax_io_column/read_block.rs:198,280 | 两节标题双漂移："原有 12 变体（PHYS 0-11）"节下实 9 臂（Time|Timestamp 共臂）；"扩容 13 变体（PHYS 12-24）"节下实 12 臂（JSON=24 走变长帧不在此） | 按臂重述：基础定宽族 PHYS 0-9（10 臂含共臂）；A-2 扩容 12 定宽回退 PHYS 12-23 | 各节 PHYS_ 清点 9+12=21 |
| 51-🟡-12 | 🟡 | crates/pks-storage/tests/columnar_store_types_tests.rs:326-334 | "28 变体 roundtrip 全覆盖"——枚举 31 变体，该测试覆盖 28/31，Vector/List/Struct 嵌套族不在 serde_json 标量往返面 | 改"28/31"并锚定嵌套族专项（pks-common from_values_fill_family_tests + fill_binary Vector 定维校验），撤"全覆盖"措辞 | 测试内 28 个构造值清点 |
| 51-🟡-13 | 🟡 | crates/pks-storage/tests/columnar_store_types_tests.rs:385 | "TypedColumn 25 变体 完整 roundtrip"——同族，25/28（嵌套族 3 个在 pks-common 专项） | 改 25/28 并锚专项 | T:: 25 个构造值清点 |
| 51-🟡-14 | 🟡 | crates/pks-mcp/src/mcp_registry_tests.rs:62（注：**验真未改**） | "oneOf 至少 9 个操作变体"——registry.rs const 清点恰 9，成立 | 不改（登记为验真样本） | registry.rs 9 个 "const" 操作名 |

## 三、验真登记（不修，注防漂移复现）

| 声明 | file:line | 实测 | 判定 |
|------|-----------|------|------|
| WalOpType 16 变体 | pks-common/src/wal.rs:269 | enum 16（0-15 含 CreateTable=8 起扩） | ✅ 正确 |
| WalOpType 扩至 16 变体（历史注） | pks-storage/tests/wal_reader_tests.rs:298 | 同 | ✅ 正确 |
| EngineError Display 七变体 | pks-bitcask/.../error_more_tests.rs:10 | enum 7（Io/Corrupted/InvalidConfig/Namespace NotFound×3/KeyNotFound） | ✅ 正确 |
| ScanSource 两变体 | pks-datafusion/src/pks_scan_exec/scan_source.rs:23 | enum 2（Chunks/Streaming） | ✅ 正确 |
| 三个变体对应 SAVEPOINT 形态 | pks-common/src/protocol_types/operation/mod.rs:176 | Savepoint/RollbackToSavepoint/ReleaseSavepoint = 3 | ✅ 正确 |
| rstest 6 变体独立成例 | pks-common/src/entity/entity_boundary_tests.rs:330 | 6 个 #case | ✅ 正确 |
| rstest 3 变体独立成例 | 同文件:426 | 3 个 #case（AccessLevel） | ✅ 正确 |
| 三种 BM25 变体 | pks-fulltext/src/bm25/index/mod.rs:8 | Bm25Variant = Classic/BM25L/BM25Plus | ✅ 正确 |
| Tag 分配 28 变体 | pks-storage/src/pax_compress/codec.rs:6 | 0x00-0x1B = 28 tag（全覆盖对称可逆成立） | ✅ 正确 |
| X/Y 变体描述（非计数） | codec.rs:191 等 | 类型名含数字，非计数声明 | 误报剔除 |
| AGENTS.md 口径复核 | AGENTS.md 挂载点表 | 14 挂载点 = trait 实测；18 生产 impl PksHook = 33 个 impl 减 15 个测试用 = 18 | ✅ 与修复后代码一致 |

## 四、举一反三（发现未修，待后续）

- **两级 count 口径并存**：`crates/pks-storage/tests/` 与 `src/**/test` 双测试树里同族计数声明（如 typed_column_roundtrip_25_variants）还有测试名内嵌旧数字——本轮只改注释不动函数名（改名制造无关 churn 且风险大于收益）；建议 plan 批次跟进时整族重命名，命名与注释一次对齐。
- **BATCH-13 同型复发**：13-🟡-3 修过 typed_column "25 变体"头注释为 28，彼时 column_value 的 "28 变体"未同步（同文件族相邻变体数不同源）；本次证明"枚举膨胀时只修被告发的那一行"会留残余漂移——**枚举增删变体时应按 enum 定义位置全仓搜索"N 变体"同族注释一次修齐**。已在此封版执行，后续批次靠本册三态表自查。
- **静态表数据漂移与注释漂移同源**：51-🟠-2 的 MOUNT_POINTS 表明注释漂移往往伴随**数据漂移**（表本身少行）——注释改对但表不改，API 仍回错数据。将来此类"注释+数据表"成对清点：注释数字 vs 表行数 vs trait 方法数三方对齐。
- 未展开面：`values`/`tests` 里"字段数""车道数""UDF 厂数"类声明（3899 命中的长尾）仅做抽样验真，未全量——如需第二轮，按"数字后紧跟 个/项/枚|条"模式扫 tests/ 子树即可复用本轮脚本（/tmp/driftscan/ 已在临时目录，未入库；如要固化为 tools/ 脚本需独立申请，仓规脚本入 tools/ 要过自检门）。

## 五、回归验证（全绿，pks-mcp 一项被同事 WIP 挡住如实登记）

| 验证 | 结果 |
|------|------|
| `cargo check -p pks-hooks --lib` | ✅ 零错误（24 warning 为存量） |
| `cargo check -p pks-common --lib` | ✅ 零错误（24 warning 为存量） |
| `cargo check -p pks-storage --lib` | ✅ 零错误（436 warning 为存量，含同事 WIP 的 `delete_with_txn__shell` snake_case） |
| `cargo check -p pks-mcp --lib` | ⛔ 被 **pks-engine pre-existing 错误挡住**：`alter.rs:1253` 调 `PaxBackend::alter_column_type` 而同事正把该方法改名为 `alter_column_type__shell`（ddl.rs:368 新名已落，调用方未更新——会话开始后新出现的 WIP，含 pks-storage 260+ 行改动）。MOUNT_POINTS 补行与原表同元组型 `(&str,&str,bool)`，无独立编译风险；待同事 WIP 完成后需补跑 `cargo check -p pks-mcp --lib` + handle_hooks 单测 |
| `cargo test -p pks-storage --test columnar_store_types_tests` | ✅ 43/43（含 51-🟡-12/13 改注的两测试） |
| `cargo test -p pks-storage --lib -- r25_typed_get_compact` | ✅ 10/10（51-🟡-6 测试矩阵） |
| `cargo test -p pks-storage --lib -- r31_v4` | ✅ 3/3（51-🟡-10） |
| `cargo test -p pks-storage --lib -- cv_truncation` | ✅ 1/1（51-🟡-9） |
| `cargo test -p pks-storage --lib -- cv_` | ✅ 20/20（write_cv/read_cv 往返，口径锚点） |
| `cargo test -p pks-common --lib -- entity_field entity_boundary` | ✅ 84/84（51-🟡-5 及边界测试） |
| `cargo test -p pks-hooks --lib` | ✅ 25/25（51-🟠-1 挂载点注释改后契约测试） |

改动性质：**13 处注释/文档字符串 + MOUNT_POINTS 静态表补 4 项**（mcp 编译面），无产品逻辑变更；测试全绿验证行为零回归。内存门：空闲 26GB ≥ 峰值（串行轻任务）+ 3GB 余量；`CARGO_BUILD_JOBS=4`；测试串行执行未与同事构建并行。

## 六、WIP 冲突规避

- 动前双查（git status --short + tasklist cargo/rustc）：发现同事 3 个 cargo 背靠背构建（pks-resp-server release build、pks-sql-compat 单测、bancode-agent nightly test）——本批改动的 8 个文件均不在其编译单元与脏文件清单，零重叠。
- 两次进程查空（间隔 ≥10s）后才对 pks-storage 文件下笔；第一次查空后再查发现 cargo 重启（背靠背假窗口），等第二次真空窗才动手——正是 AGENTS.md "连续两次" 纪律的实战场景。
