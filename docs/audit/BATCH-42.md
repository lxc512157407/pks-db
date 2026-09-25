# BATCH-42 审计登记册（架构宪法合规审查 + 自学习红线修复，2026-09-25）

- 基线：2026-09-25 工作区
- 触发：用户问"架构与路线图是否有违背"（AI 写码 + AI 审核流水线的宪法级对表）
- 审查范围：七大宪法（roadmap「架构优化七大宪法」）+ AGENTS.md 插件优先三反模式 + 信创依赖白名单 + WAL 唯一性/DDL 边界

## 一、审查结论总表（2026-09-24/25 两轮，file:line 级证据）

| # | 宪法 | 裁决 | 证据要点 |
|---|------|------|---------|
| 1 | DSQP 红线 | ✅ 合规 | executor/protocol 源码+Cargo 依赖双查零 SQL 解析器；SQL 隔离在 pks-sql-compat/pks-datafusion/pks-pgwire |
| 2 | PAX 红线 | ✅ 合规 | 单行 bitcask 行缓冲（backend_impl.rs insert_binary）+ 批量 8192 阈值直组 PaxBlock；读列优先延迟物化 |
| 3 | 二进制红线 | ⚠️ 两违例点 → 本批修复 | ①aggregate_helpers.rs:83 CountDistinct 逐值 JSON 文本判等；②wal_codec.rs TAG_ARRAY/TAG_OBJECT(0x05/0x06) WAL 帧内嵌 JSON 文本 |
| 4 | 自学习红线 | 🔴 实质违背 → 本批修复 | 九学习器纯内存零序列化（self_learning 全目录 11 文件、AdaptiveTokenizer、AdaptiveRouter、QueryTracker） |
| 5 | 微内核红线 | ✅ 合规 | TableHandle 65 行纯容器 |
| 6 | 管道红线 | 条文过时 → 本批修宪法 | pipeline_core 装饰器栈已删（合法架构演进），横切实际由 13 挂载点+16 PksHook 适配器承担；条文仍写"Layer 化" |
| 7 | 控制面/数据面 | ✅ 基本合规 | 主闸门在 leader_dml before_gate（routing.rs:532 可短路不进 WAL）；灰区=归属盖章 fail-closed 兜底+不可变表第三层防御（纵深防御设计意图） |
| — | 插件优先三反模式 | ✅ 零违例 | 反向钩子命名 0 / 主路径 import 具体插件 0 / pax_wal 仅历史注释 |
| — | 信创依赖白名单 | 条文过时 → 本批修宪法 | 白名单 5 crate vs 实际直接依赖 ~43（datafusion/hyper/rmcp 等 feature 门控适配层）；核心引擎零外国依赖未破 |

## 二、修复清单（谁的问题修谁）

| 编号 | 项 | 归属 | 处置 |
|------|----|------|------|
| 42-🔴-1 | 自学习九学习器序列化补齐 | pks-vector/pks-fulltext/pks-learned-index/pks-storage/pks-engine | 见 W1 系列：derive+快照+save/load+flush/recover 接线+roundtrip 测试 |
| 42-🟠-2 | CountDistinct 类型化判等 | pks-executor | `HashSet<&Value>` 直接判等（Value: Eq+Hash），移除逐值 to_string |
| 42-🟠-3 | WAL Array/Object 二进制嵌套 tag | pks-storage | **复用 pks-common binary_codec 现成 Json 递归编码**（用户指正"wal之前做过，不要重复造轮子"——首版手写 0x07/0x08 递归已重构删除）：新容器 tag 0x07 + `[len][encode_value_to_bytes(&CompactValue::Json(v)) 产物]`，深度上限/count 防 OOM/有序编码全部继承既有实现；旧 0x05/0x06 帧保留兼容读（崩溃恢复可读旧 WAL） |
| 42-🟡-4 | 管道红线条文修订 | docs/roadmap.md | "Layer 化"→"Hook 挂载或单点封装，禁止散嵌主路径"（宪法随合法架构演进更新，非放宽） |
| 42-🟡-5 | 依赖白名单分层口径 | docs/roadmap.md | 核心零外国依赖红线不变 + 工具类允许清单 + 适配层须 optional |

## 三、修复验证门（2026-09-25 全部通过）

- [x] 根包默认 feature 全集 `cargo check --lib` 零错误（含 vector-search/learned-index/distributed/crypto-gm/sql-full）
- [x] pks-vector self_learning 模块 58/58（含 roundtrip 三性：可序列化 JSON 往返守恒 / 可迁移恢复到新引擎等值 / 可回滚默认快照=冷启动）
- [x] pks-fulltext tokenizer 71/71（含 export→restore 新实例分词行为一致）
- [x] pks-storage wal_codec 30/30（新 tag 0x07/0x08 roundtrip + 旧 JSON 帧 0x05/0x06 兼容读 + 深嵌套/unicode + 截断容错）
- [x] pks-executor aggregate 36/36 + aggregate_helpers 21/21（含 B42 混型专项：1/1.0/"1"/true 互异计 4——旧 JSON 文本序列化会误折叠 1 与 1.0，新实现严格更保真）
- [x] pks-engine learning_persist 2/2（None no-op / 空库建目录）
- [x] 全量回归：storage 1287/1287、executor 1000/1000、learned-index 189/189、fulltext 101/101、vector 1233/1234
  （唯一失败 `hnsw_insert_tests::insert_multiple_all_searchable` = 并发全量下 flaky，单测隔离两轮重跑均绿——与 plan57 记录的 B20/B30 flaky 家族同性质，非本批引入；本批改动面为纯新增快照方法+字段可见性，不触 HNSW 插入路径）
- [x] 二进制红线复查：wal_codec 内 `serde_json::from_str` 仅存于旧 tag 0x05/0x06 兼容分支（写侧已零 JSON 文本）
- [x] 继续优化轮：binary_codec off-by-one 修复（common 43/43 binary_codec + 799/799 全量）；learning_persist 域隔离瑕疵修复（锁中毒不再连累其余学习态落盘）；state.rs 冗余解析清理
- [x] 收尾轮：plan41.1-night-watch 按自身条款归档至 tests/audit_archive/（遗留清单 ⑤ 清零）；binary_codec 消费方回归闭环（bitcask 1101/1101、approx 71/71、vector json/snapshot/self_learning 子集 5+8+58 全绿）

## 三·补、落盘契约

学习态落 `persist_dir/learning/` 三件（JSON——元数据域非数据面热路径，豁免二进制红线）：
- `tokenizer.json`：全局分词器词典 + 共现统计（bigram 键形态 `"a,b"`）
- `self_learning.json`：每向量存储的 `SelfLearningSnapshot`（键名 `::`→`__` 转义，与 .pksv 同规则）
- `adaptive.json`：`{query_tracker: {patterns,max_patterns,total_queries}, adaptive_router: {features,hot_fields,auto_optimize_threshold}}`

失败语义：save 单件失败 WARN 保持旧快照（临时文件 + rename 原子换名）；load 失败/形态不符 → 冷启动 + WARN，不阻塞启动。挂载点：`PksDb::flush()`（与向量索引同窗口）/ `recover_from_disk()`（启动路径）。

## 四、过程注记

1. 登记册编号顺延说明：BATCH-41 已被 SLT 战役占用（B41 假列嵌套位修复，95.0%），本批顺延为 42。
2. 编译窗口纪律：同事 build 进行中（LTO 链接期）时现存源码编辑等待窗口，新文件（登记册/快照模块）先行落盘；编辑全部限于同事 WIP 面之外的文件（BATCH-15 十四期 WIP 的 pax_query/frame_cache/context 等未触碰）。
3. 审查方法：机械判（grep 字面量）+ 语义判（两 Explore 代理 file:line 证据）+ 高风险结论亲证（CountDistinct 原文、self_learning 零序列化 rg 空）。
4. 自我修正记录（修订者是最大新 bug 源的活例）：①cooccurrence 排序行曾被误改为 `b[1] as u64 + b.1`，当场发现改回；②learned_index_helpers 曾落入带 `unreachable!` 的占位残稿，立即替换为真实实现；③W3 测试断言曾设计错误（"帧内无 0x05 字节"——0x05 作为数值字节合法出现），改为结构性判据；④snapshot.rs 的 QueryOutcome 路径两次修正（super→super::super::core）；⑤**W3 首版手写 0x07/0x08 递归编码系重复造轮子**（binary_codec 已有 `encode_json_value` 全套），用户指正后重构为薄委托，手写版缺的递归深度上限/count 防 OOM 两缺陷随之由既有实现补齐。
5. **binary_codec 既有 off-by-one——本批已修（B42 测试暴露）**：`encode_json_value` 原允许在 depth=128 写降级 Null 叶子，而 `decode_value_depth` 在 `depth >= MAX_DECODE_DEPTH(128)` 即拒读——**写入成功、读取解码失败**的写入/读取不对称（超深嵌套 JSON 值场景）。修复：编码降级阈值改为 `depth + 1 >= MAX_RECURSION_DEPTH`（depth=127 处降级，产物最深 Null 叶子 depth=127，解码可读）；既有测试 `encode_json_depth_cap_degrades_to_null` 的错误断言（"被解码器拒绝=双向防御一致"——把不对称钉成了特性）一并改写为对拍断言（超深产物必须可解码 + 深度受限 + 最深层为降级 Null）。影响面：仅 depth≥127 超深降级路径，解码器未动，存量浅层数据零影响；验证 common 799 / storage 1287 / executor 1000 全绿。
6. **commit 哈希失效问题——实测修正（B42 收尾轮，脚本化核验推翻"全量失效"断言）**：提取 docs/plans + docs/audit 全部 hex 引用 264 个，分类：**136 个现行可达（52%）/ 116 个真失效（44%，`git cat-file` 对象已 GC，backup-master-pre-rewrite 分支亦无）/ 12 个数字型误捕**（日期 20260825、issue 号等被 hex 正则误捕）。核验代理"全部 plan 文档哈希引用均为重写前旧值、全量失效"的断言**夸大一半**——失效集中在早期 plan 正文（plan36/37/38/40 时代的引用），BATCH 登记册与近期 plan 记录的哈希基本现行。失效哈希旧对象已物理消失，自动映射不可行（backup 分支同域提交主题措辞非逐字一致，精确匹配 0）；SHA 级追溯按需人工考古（提交主题 + 日期检索可行）。首版分类脚本自身踩了 CRLF 污染坑（hash_refs.txt 带 \r 导致误报"264 全现行"），od 逐字节定位后清洗重跑——两轮脚本结论都被核验推翻过一次，机械统计必须抽验（铁律重演）。
7. WASM 级兼容性注意：WAL 新写侧 0x07 后，旧版本二进制无法读新帧（前向不兼容）；0x05/0x06 旧帧新二进制可读（后向兼容）。若存在滚动升级场景需评估（当前单机嵌入式形态无此场景）。
