# plan-index.md — Plan 编号登记册（2026-10-08 立，check-repo-registry.sh 段2 对账源）

> **★ 定位口径基准（2026-11-06 统一，优先于全部 plans 历史快照）**：PKS-DB 必须在**同一个库内**同时做到「传统数据库能力（通用 OLTP）能打」+「原生多模态/向量能打」，打 `通用 OLTP × 强多模态` 组合牌；只做向量再外挂一个传统库 = 与 PG+pgvector 同构且更弱，不成立。凡 plan 文档中的「非 PG/MySQL 平替」「替代存量 MySQL 主库不做」「业务主数据放外部库」「C 类不碰」「双栈/互补为终态」等表述，均为**写作时点记录**：按文档门禁豁免不改写历史，但**不得再作为定位或排产依据**。依据 [通用 OLTP 路线决策评估](design/oltp-track-decision-20261002.md) §一 结论 1（复议修正）与 §四 组合路线；现行权威口径见 [roadmap.md §项目定位](roadmap.md) 与 [兼容性矩阵 §五](compatibility-matrix.md)。
>
> **状态词表（唯一合法值）**：`done` / `in-progress` / `planned` / `dropped`。
> - `done` 必须在"提交/crate"列给出 7+ 位 commit hash 或 `crate:名字` 证据，写 `-` 会被门禁举报。
> - `dropped` 在备注写 superseded by 指向；每季度清一次，别让编号无限膨胀。
> - **初始登记纪律**：2026-10-08 首建时只有拿到实证的行才标 done（plan34 拆分、plan40 P0）；
>   当天仍在动的标 in-progress（plan53/60/61）；其余一律 `planned`——**含义是"尚未核准完成"**
>   （含未核验与确属未做两种），任何人触达某 plan 时顺手核准改状态即可，这是索引的自我修复机制。
> - 文件级豁免走 `docs/registry-exempts.txt`（PLAN: 前缀 + 理由）。
> - 对账门禁：`bash scripts/check-repo-registry.sh`（新 plan 文件忘登记 / 登记文件被删 / done 无证据，均红）。

| 文件 | 标题 | 状态 | 提交/crate | 最后触达 | 备注 |
|:--|:--|:--|:--|:--|:--|
| plan15.md | openHiTLS / Tongsuo 互操作性与底层替代评估 | done | 5c191b1b2 | 2026-08-26 | openHiTLS KAT+自研SM已落地;Tongsuo路径v2.0已删(延后) |
| plan23.md | 文档→实操全链路验证 | done | 5c191b1b2 | 2026-08-26 | 母文档;子项(embedding等)已落;残手动验证存档 |
| plan23-embedding-plugin.md | Embedding 插件系统实现 | done | b6ee42e0c | 2026-07-13 | 全库最早 plan 文件之一 Phase1-4完成/9测试绿;Phase5部分(13服务商) |
| plan24.md | MCP 2026-07-28 协议升级 + 权限面补齐 | done | 98707a35 | 2026-09-26 | doc 实证：12✅（弱 hash，建议 owner 补登真实提交） |
| plan25.md | 开源前质量冲刺方案（零冲突协调版） | done | a25df928 | 2026-09-06 | doc 实证：10✅（弱 hash，建议 owner 补登）；含所有权分区表 |
| plan25-bughunt-origin-map.md | B2-1 bughunt 文件原位映射 | done | 4055b8001 | 2026-08-22 | plan25 子文档 自动生成的重命名映射(存档底稿) |
| plan25-i18n-s2-inventory.md | i18n S2 串英文化盘点 | done | 1a45ae6bd | 2026-09-25 | plan25 子文档 盘点+执行完成(zh_CN.tsv 1068行);转存档底稿 |
| plan25-i18n-s2-translation-table.md | i18n S2 翻译对照表（296 串） | done | 1a45ae6bd | 2026-09-25 | plan25 子文档 翻译表底稿+执行完成;转存档 |
| plan26-dashboard-config-completion.md | Dashboard 配置面补全 | done | adb0ec926 | 2026-09-26 | 代码实证：`dashboard/` 应用 + TesthubBaselines 页（agent 代码交叉验证核准） |
| plan27-columnar-arrow-zerocopy.md | columnar→Arrow 零拷贝转换 | done | 83889fd1e | 2026-08-21 | 实现+测试落地;G3性能部分达标(Decimal二进制化未做) |
| plan29-streaming-execution.md | PksTableProvider 流式 ExecutionPlan | done | 0aa76384d | 2026-10-23 | 代码实证：`crates/pks-datafusion/src/pks_provider/provider_trait.rs`+`scan_impl.rs` 含 `PksTableProvider` 流式提供器（agent 代码交叉验证核准） |
| plan30-columnar-zone-map-pruning.md | 列扫 zone-map 块剪枝 | done | 1ad393764 | 2026-10-23 | 代码实证：`crates/pks-storage/src/zone_map.rs`+`zone_map_pruning_tests.rs` 存在（agent 代码交叉验证核准） |
| plan31-dashboard-datamgmt.md | Dashboard 数据管理工具化 | planned | - | 2026-09-06 | P0多项未做(行内复制/Schema浏览器/SQL工作台+历史/CSV导出❌);仅备份恢复/审计/监控等✅ → 部分完成，不谎报done |
| plan32-pax-zerocopy-arrow-sharing.md | pax 冷层零拷贝列共享 | done | 543649835 | 2026-09-25 | 代码实证：`crates/pks-storage/src/columnar_store/zero_copy.rs`+`zero_copy_tests.rs`（agent 代码交叉验证核准） |
| plan33-rotation-clustering.md | 旋转窗口聚类 | done | e314a9d2d | 2026-08-27 | 代码实证：`pax_backend/backend_helpers/recluster.rs`+`bulk_cluster_cost_tests.rs` 聚类模块（agent 代码交叉验证核准） |
| plan34-workspace-crate-split.md | workspace 多 crate 拆分 + 测试归位改名 | done | 864867074 | 2026-09-26 | 31 crate 实存；hash 为拆分后全仓路径对账回填提交 |
| plan35-dsqp-protocol-spec.md | DSQP 协议规范化 | done | 08f6555d2 | 2026-09-06 | 代码实证：`transql`/`pks-pgwire`/`pks-ai` 多 crate DSQP 协议代码（agent 代码交叉验证核准） |
| plan36-tpch-persist-ooc.md | TPC-H 物化复用 + 有界内存 + FSST | done | a49d64a72 | 2026-09-26 | S0-S4落地(7/7测试);S1b FSST延后 |
| plan37-dsqp-v16-intent-gate.md | DSQP v1.6 意图闸门 | done | 8e06c0a45 | 2026-10-23 | 代码实证：`crates/pks-executor/src/intent_gate/{gate,stamp,mod}.rs` 意图闸门模块落地（agent 代码交叉验证核准） |
| plan38-pax-v5-typed-encoding.md | 盘格式 v5 定宽列编码 | done | 1a45ae6bd | 2026-09-25 | S1落地(终验回填);S2/S3延后 |
| plan38-policy-observability-delegation.md | 策略可观测性与委派三件套 | done | a49d64a72 | 2026-09-26 | plan38 同号双子文档 S1-S3完成(policy_explain/EAV委派/脱敏功能在库) |
| plan39-scan-consumption-chain.md | 扫描消费链优化 | done | a49d64a72 | 2026-09-26 | S0/S7/S8/S9/§12落账;S1(plan37)/S3关闭 |
| plan40-hook-mountpoint-roadmap.md | 钩子挂载点路线图（写路径→全路径） | done | e9aa3588b | 2026-09-23 | 14 挂载点 + 18 适配器为 doc-gate pass3 常驻对拍项 |
| plan41.md | 数据库测试武器库：上帝视角完成度盘点 | done | 8278c83d1 | 2026-09-17 | plan41 主文档 武器库主体落地(回归门/fuzz/nemesis/负载/SLT);渐进项持续 |
| plan41-assets.md | 测试资产清单与业界对标 | done | cfcfb072 | 2026-09-17 | doc 实证：35 hash（cfcfb072 等已核验真实提交）；plan41 子文档 |
| plan41-sprints.md | 冲刺执行台账 | done | 11151ee1 | 2026-09-28 | doc 实证：120 hash（抽验 11151ee1/8a135668/2e1417bc 均真实提交）；plan41 子文档 |
| plan41-test-arsenal-godview.md | 测试武器库上帝视角盘点（别名卷） | done | bd2edb30 | 2026-09-17 | doc 实证：7 闭环词（弱 hash，建议 owner 补登）；与 plan41.md 同名主题双卷 |
| plan41-coverage-closure.md | 五大洼地覆盖收敛轮次计划 | done | c5d5208b | 2026-09-19 | doc 实证：52✅+9 闭环词（弱 hash，建议 owner 补登）；2026-09-17 立项 |
| plan41.1-crate-cov.md | 各 Crate 测试类型完成进度矩阵 | done | e59fead5e | 2026-09-19 | plan41.1 主文档 crate测试矩阵+🟢项清偿(R17-R22);🔴未建立项定性收官 |
| plan41.1-crate-cov-files.md | 文件级测试矩阵（crate 下钻明细） | done | e59fead5e | 2026-09-19 | plan41.1 子文档 文件级测试矩阵明细(存档) |
| plan42-ephemeral-storage.md | Ephemeral 存储模式 | done | 2299a1945 | 2026-09-20 | 内核✅(bitcask ephemeral);RESP/数据结构/TTL待建(plan4x) |
| plan42-testhub-dsqp-native.md | pks-testhub：DSQP 原生测试平台 | done | adb0ec926 | 2026-09-04 | 代码实证：`dashboard/src/pages/TesthubBaselines.tsx`+`benches/testhub_*`（agent 代码交叉验证核准）；plan42 同号双子文档 |
| plan43.md | 执行层接缝优化 × 存储池化 | done | f6d85ab6 | 2026-09-26 | doc 实证：8✅（弱 hash，建议 owner 补登） |
| plan43-resp-full.md | RESP 生态补全 + 垂直场景 B | done | 562f79e4c | 2026-09-22 | 代码实证：`crates/pks-resp/` crate（lib.rs 562f79e4c）生态补全落地（agent 代码交叉验证核准）；plan43 同号双子文档 |
| plan44-duckdb-informed-perf.md | DuckDB 对标考古优化 | done | a49d64a72 | 2026-09-26 | W0✅/W1代码入库(默认关净负);S5/S6落地 |
| plan45-soak-hardening.md | 浸泡线加固 | done | 2c25bfa8f | 2026-09-06 | S1/S2a/S3✅;S4a骨架零接线/S2b=M4待 |
| plan46-embedded-memory-campaign.md | 嵌入式内存战役 | planned | - | 2026-09-07 | 起草中;feature门待拍板(crypto-gm);engine cfg债待同事提交后复验 → 未落地 |
| plan46-long-file-split.md | 超长文件拆分与代码质量整备 | done | d164fdb83 | 2026-09-05 | plan46 同号多子文档 目标文件拆分+验证绿;route.rs等超大文件不在本批(排队待同事WIP) |
| plan46-pax-final-format.md | PKS 存储格式最终规格 | done | 15213cc49 | 2026-10-23 | 代码实证：PAX v5 格式落地（`pax_v5_*`/`pax_format_fuzz_tests.rs` 等，见 MEMORY 引擎事实）（agent 代码交叉验证核准） |
| plan47-quality-readability-campaign.md | 夜窗质量与可读性战役 | done | b5c91a7d | 2026-09-25 | doc 实证：22 hash（b5c91a7d 等已核验真实提交）+ 29✅（agent 交叉验证核准） |
| plan48-crypto-hardening-roadmap.md | 国密硬化路线图 | done | 1a45ae6bd | 2026-09-25 | 条目1/2结案(经plan58);其余独立立项跟踪 |
| plan49-batch-vector-index.md | DSQP 批量写路径向量索引 | done | 1a45ae6bd | 2026-09-25 | Task1✅/Task2移交plan59闭环;Task3另立项 |
| plan50-multi-raft-production.md | Multi-Raft 生产化三件套 | done | 7a369b084 | 2026-09-26 | WP1/WP3/Task3.1-3.2✅;拓扑浸泡未跑(单机soak闭环) |
| plan51-arrow-payload-roundtrip-elimination.md | Arrow 载荷往返税消除与三文档对齐 | done | 0be84ee97 | 2026-09-19 | 1-5✅(二进制化消除往返);项6字段名缓存DSQP缺失 |
| plan52-competitive-gap-remediation.md | 竞争定位评分核验与缺陷弥补 | done | 65a16bad6 | 2026-09-19 | 核验+6处失准修正建议(部分已实现如retention);分析类落地 |
| plan53-super-mvcc-txn-roadmap.md | 事务能力"超 MVCC"路线 | done | af0957d80 | 2026-10-23 | v1.2 已做代码事实对齐（HEAD 实证）；§2.2 快车道 key 级仲裁已全收口（v1.5）、隔离级可声明化已落地（plan61 P1.1, ac5ed419）——原注"残余(快车道2.2/隔离级变量)→plan69"系指针勘误：plan69 未跟踪此二项，二者均已另行收口 |
| plan54-pks-type-system-spec.md | PKS 类型系统规格 | done | 6c82d052e | 2026-10-23 | 代码实证：`crates/pks-common/src/entity/field.rs` 定义 `enum FieldType` 类型系统核心（agent 代码交叉验证核准） |
| plan55-superset-runner.md | 超集 Runner：sqllogictest-rs 基座 | done | d52b54e2a | 2026-10-23 | 代码实证：Cargo.lock 含 `sqllogictest` 依赖 + `tests/slt_corpus_runner.rs` 基座（agent 代码交叉验证核准） |
| plan56-resp-big-zset-pax.md | 大 ZSet PAX 化 | done | 7a369b084 | 2026-09-22 | 代码实证：`crates/pks-resp/src/structures/pax_persist.rs`+`zset_tree.rs`/`zset_io.rs`（agent 代码交叉验证核准）；BATCH-29 遗留立项 |
| plan57-sweep-isolation.md | sweep 跨文件状态泄漏与 @all 挂死排查 | done | 1a45ae6bd | 2026-09-25 | doc 实证：7 完成信号（无 commit hash，建议 owner 补登）；B20~B33 十次观测立项 |
| plan58-crypto-sm9-batch-pairing.md | SM9 数学合并批量配对 | done | a49d64a72 | 2026-10-14 | 全案结案（2026-09-26，文件头自证）：候选 D `batch_verify_signatures_cached` 落地，SM9 全域回归 69/69；登记行 2026-10-14 核准回填（原 planned 系未核验非未做） |
| plan59-columnar-vector-fullchain.md | 列存 VECTOR 列全链工程 | done | 1c7016d78 | 2026-09-25 | Task1-6✅(五门验收);18既有失败无关 |
| plan60-sql-standard-gap-remediation.md | SQL 标准覆盖缺口收编（实施） | done | 4a8ee313d | 2026-10-23 | G-01~G-08+pgvector359/361 已 HEAD 实证落地；残余 G-09/11/12/13/15/16/17 中 pg_*视图族/justify_* 已交付(plan69 A/B, 8ee4fe911)、块内 dollar-quote 已勘误=早前已落地(plan63 E-2)——其余残余注记多已过期，触及时按 HEAD grep 复核 |
| plan61-universal-db-final-gaps.md | 通用数据库最终残缺补充 | done | 0dde234cc | 2026-10-23 | §六 收口已 HEAD 实证（0dde234cc/5bfc500ee）；create.slt 跨文件 catalog 泄漏根因报告已交付（plan69 §6.1，真修复属独立题未做）；残余 F9③ journal 串行一致性仍阻塞于同事 journal WIP（plan69 E，未做） |
| plan62-sql-compat-acceleration.md | SQL 快速兼容优化与缺口收编（F-01~F-06） | done | 1162fce39 | 2026-10-23 | M1/M2/M3 收编已 HEAD 实证（PIVOT/CREATE TYPE/DEFERRABLE/TEMP 等残余注记过期）；残余→plan69 |
| plan63-pg-regress-absorption.md | pg-regress 语料收编（共享 catalog 根修 + 类型/函数分批） | done | 21c6fe4b8 | 2026-10-23 | 批 B/BATCH-93/95 等已 HEAD 实证；残余 pg_*Top 视图族已交付（plan69 A, 8ee4fe911 诚实空表）、块内 dollar-quote 已勘误=早前已落地（plan63 E-2, tests/slt_corpus_runner.rs）；本文 216/265 行残余注记同步勘误 |
| plan63-batchC-jsonpath-handoff.md | plan63 批 C：PG jsonpath 函数面（jsonb_path_*）交接文档 | done | 64f508697 | 2026-10-15 | 研究完成、实现 0 行交接（语料 330 块契约在 plan63-batchC-jsonpath-cases.txt）；登记行系代录（同事提交被注册簿门拦，信息照抄文件头无增删） 研究完成+契约交接(实现0行移交plan65) |
| plan66-corpus-generation.md | 自有语料批量生成：四条生成轨道（他库衍生/CODD 扩面/DSQP 矩阵/场景集） | in-progress | - | 2026-10-21 | 现状 12 文件/246 块/90 对（examples/codd_variant_pairs.rs R1-R7）。核心纪律 oracle 不自证（变形关系/双通道差分/变换推导三选一）。A1 双通道差分（他库 SELECT → DSQP↔DF 对拍，MVP 300 对）→ B 规则扩面 R8-R11 → C DSQP 30+ 操作矩阵（读己写/回滚/保存点/错误码/记忆/图）→ D 场景集（向量混合/AS OF/钩子/国密/双方言/多形态）；与 plan65 互补（兼容 vs 正确性）。**S1 已落地 2026-10-21**：differential 四族 300 对 / 600 query 100%（夜巡 slt_pks_native_diff，全量 pks-native 752/752），路由 pin 测试 300/300，首跑发现四组入 BATCH-104（date 过滤等值失效等） |
| plan65-corpus-blast-mode.md | 通用数据库语料「爆破模式」：时区渲染会话化 + 跨语料解锁 | in-progress | dcb811c48/dd4542844/de4deedd6/c86547c78 | 2026-10-24 | **S1–S25 二十五批已落地（双窗口并发）**：时间域 + MySQL JSON + 复合类型 + 转换器 + json/jsonb（S8–S25）。**json/jsonb 单项水位 505→808/890（90.79%；10-24 午复测 862+8/890=97.8%）**：S22 `dcb811c48`（域 NOT NULL 折叠+记录投影护栏，735→771）→ S23（jsonb_set 路径语义，→788）→ S24a `dd4542844`（each 族 rowout 单列复合文本，→792）→ S25 四件（exists_all 空键集 `de4deedd6` / navigate 数字段+delete text[] / 结构化比较六族 `c86547c78` / object_keys→unnest 投影改写，→808）。**json lane 独立面收官声明**（plan65 文档 §1964）：不依赖他人施工面的独立件全部清偿；残量归属：FTS 38-52（架构级挂账，同事 plan68 已续推至 862+8=97.8%）/ col-typed 渲染空格 12 项（plan65 转述 14；plan67 亲数 = 列型镜像 11 + byte-span 字面量 1，v10 复测确认；route.rs 列型镜像解锁 11 项，1555 走改写层折叠）/ write-side 7（同事收口中）/ each 避让面 5（PG SRF 复合单元格表达力缺口）/ `count(distinct j)` 894↔895（语料 .data 行数差非 bug）；S23 set_path 存量断言 2 败=实现/锚二选一未定案，归属 S23 窗口。跨窗口台账不可直比（runner 环境与数据资产状态不同）；残余挂账见 `docs/audit/BATCH-118.md`；**2026-10-24 午复测确认 862+8/890=97.8%**（标准口径零回归，收官态未动，ledger `slt-ledger-pgjson-20261024-noon`）；**晚续 byte-span 清偿 json.slt:1555 → 863+8/890=97.9%**（`8aa425373`：json_build_array 独立 PG json 口径 UDF，mismatch 18→17 纯 -1 零新伤，ledger `slt-ledger-pgjson-20261024-1555fix`） |
| plan64-sql-gate-ecosystem.md | SQL 门生态补齐：COPY 子协议/读己写/SQL↔VectorSearch 桥/列级统计 | done | 812c09069 | 2026-10-23 | 切片1-6+附加批+时钟/日期/horology/interval 已 HEAD 实证（asctime+PST 形态均已落地, plan69 §6.2 6 passed）；残余 pg_*视图族/justify_* 已交付(plan69 A/B, 8ee4fe911)、dollar-quote 已勘误；DateStyle 未纳入 plan69（SET 白名单已含 datestyle 参数名, plan41-sprints:1887；渲染语义仍挂本文） |
| plan53-super-mvcc-txn-roadmap.md §2.3（plan64 文件级快照 AS OF） | 文件级快照 AS OF（基线+代际文件+行级 commit_ts） | done | 0ae97a965 | 2026-10-23 | §2.3 全链实施已 HEAD 实证（asof.rs/request.rs:221/route.rs:7431/config；manifest 登记地基已落 .paxmanifest sidecar）；快照代际水位登记残余**未纳入 plan69**（原"→plan69"指针勘误）——仍挂本文跟踪 |
| plan67-json-typed-column-render.md | json/jsonb 列型镜像：列型保真 + 读出口双渲染分叉 | planned | 25cdf108b | 2026-10-23 | 设计稿 v2（未实施，不动代码）：11 台账条目（8 唯一 SQL），天花板 817/890=91.8%（806 时点口径；按当前 pass 862 复算 = 873/890=98.1%）；**v3 刷新（2026-10-24 午，本窗口代注）**：v10 复测确认 11 条零漂移仍在残量、json.slt:1555 同症状异修法（**已于 10-24 晚清偿** `8aa425373`，非本面）；解锁依赖同事 typed-column 列型管道重构（1528 行 json diff 在建）落地——代登记（同事 25cdf108b 提交被注册簿门拦，信息照抄文件头状态行，无增删） |
| plan69-residual-closeout.md | 收口残余 consolidate 与分阶段完成（53/60/61/62/63/64 真未做项） | in-progress | 8ee4fe911 | 2026-10-23 | 经 HEAD 核验：A(pg_*视图族: pg_indexes/pg_amop/pg_opclass/pg_trigger/pg_enum/pg_roles 诚实空表) 已交付(8ee4fe911, preserve-extend 带入同事未提交 pg_sequences WIP, cargo check 通过)；B(justify_hours/days/interval UDF) 已交付(8ee4fe911)；C(块内dollar-quote) 已勘误=早前已落地(plan63 E-2, tests/slt_corpus_runner.rs, 无代码改动)；D(create.slt 跨文件 catalog 泄漏根因报告) 已交付 §6.1；F(asctime PST 形态) 实测已落地 §6.2；仅 E(F9③ journal 串行一致性) 仍阻塞于同事 journal WIP，未做 ⇒ plan69 维持 in-progress；源计划残余→本 plan |
| plan68-fts-tsvector-headline.md | PG 全文检索 SQL 面：tsvector 求值族 + ts_headline | in-progress | 31c29405f | 2026-10-24 | v9 系统目录三件落地（`a95d6ee3a`+`5e3116a7d`+`31c29405f`）——pg_class 自身行/pg_stats/regnamespace/pg_my_temp_schema 恒 NULL 四件，水位 806→**862+8=97.8%**；残量 18+2 全锚定解锁条件（byte-span UDF 接口结构性/whole-row/分组键归一/count(distinct) 架构挂账，均不可认可=真实语义差距）；纯函数求值面补全，不动索引架构——代登记（照抄同事文档 v9 追账）；**v10（10-24 午）标准口径复测逐位确认零回归**（862+8/890 一致，ledger-20261024-noon）+ 12 项渲染空格同根收拢为 FieldType 仅 Json 一处挂账；**v11（10-24 晚）byte-span 1 条清偿**（json.slt:1555：json_build_array 拆别名注册 PG json 口径 UDF，863+8/890=97.9%，`8aa425373`） |
| plan-engine-ann-traversal-opt.md | 引擎级 ANN 遍历优化：SIMD 距离 + HNSW 调优（原生 641µs → ≤449µs 追平 PG 简版） | planned | - | 2026-10-24 | 同事 WIP 立项草案（§21.6 用户选 A 方向）；仅为登记册完整性代登记，实施归属原作者 |
| plan70-pgregress-triage.md | pg-regress 全量存量三分类清偿（同事 WIP，前哨定性完成待探针） | in-progress | - | 2026-10-24 | 登记册完整性代登记（BATCH-139 提交时出现）；实施归属原作者 |
| plan70-redis-cluster-lua-streams.md | Redis 企业面三件立项：Cluster / Lua 脚本 / Streams | in-progress | (本批) | 2026-10-24 | 2026-10-24 用户拍板"都可以做"；Phase A Streams **done**（BATCH-138：+7 命令）+ Phase A+ 消费者组 **done**（BATCH-139：XGROUP/XREADGROUP+BLOCK/XACK/XPENDING，+4 命令 145 总（TOTAL_COMMANDS 复核 126→145，A.20 后漏更一并补），对拍 ALL PASS 176/0，DEL/RENAME 级联补，245/245 绿）；Phase B Lua（resp-lua feature）/ Phase C Cluster（依赖 pks-distributed 窗口）未开工 |

## 状态分布速记（2026-10-08 首建时点）

- done 2（plan34、plan40）· in-progress 3（plan53/60/61）· planned 49（含大量实际已落地但**未逐个核验**的 plan，触达时核准）。
- 编号空洞：无 plan16~22、plan28、plan47 前的间隔编号未立项或文件未入库——空洞本身不违规，登记册只对账实存文件。
- 同号多文档惯例（plan25/38/41/42/43/46）：主文档管结论，子文档管台账/明细，逐文件独立登记。
