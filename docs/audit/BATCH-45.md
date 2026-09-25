# BATCH-45 登记册（遗留清单四项攻坚，2026-09-25）

- 基线：2026-09-25 工作区（B42 宪法合规修复之后）
- 触发：用户指令"开始处理"四项遗留——SM9 批量验签 / plan49 批量向量索引 / plan46 嵌套帧 / plan50 soak
- 编号说明：BATCH-42（宪法合规）亦为本线产出；43/44 已被语料战役序列占用，本册顺延 45

## 处置总表（谁的问题修谁 + 诚实边界）

| 项 | 处置 | 结果 |
|---|------|------|
| SM9 G2 批量验签（plan48 条目 2） | **第一阶段落地**：`batch_verify_signatures_cpu`（rayon 并行逐个验签，对齐 SM2 同名先例）——密码学语义与逐个完全等价，非 gpu 编译面亦可调；`batch_verify` 双 CPU 臂切并行 | ✅ 3/3 测试绿（等价性/篡改精确拒绝/长度不齐防御）。**数学合并批量配对仍挂账**：随机线性合并有安全性争议（Ristenpart et al.），按 plan48 纪律需专项立项+KAT+评审 → **BATCH-46 已立项 plan58 承接** |
| plan49 Task 1 批量向量索引 | **落地**：`extract_vector_with_meta` 公共提取（逐条/批量同源语义）+ `index_vectors_batch`（按字段分组，写锁 O(行×字段)→O(字段)）；`rebuild_insert_secondary_indexes` 切换 | ✅ 3/3 测试绿（入库守恒/维度 Err/不污染）。诚实口径：HNSW 本体仍逐条 insert（图批量另立项），本批收益=锁次数，非提案"100 万 <30s"（提案引用的 `VectorStore::insert_batch` 是 PDX 布局接口非主路径——提案该处与现实不符） |
| plan49 Task 2 ColumnarInsert 索引 | **⛔ 前置缺口登记，不做假实现**：初判"ColumnValue 无 Vector 变体"**有误**（变体 batch-3 已有，List/Struct batch-4 亦有）；`column_value_to_json` 回程分支也有。真实缺口 = **列存全链对 VECTOR 列零支持**：①`json_to_column_value` 无 schema 上下文，数组降级 Str → VECTOR 列插入必报类型不匹配；②`ColumnBlock::from_values`/`compute_zone_map_and_encode` 对 Vector 值零分派（columnar_store grep 零命中）；③建表/读侧 manager/table.rs 对 VECTOR 零提及——建表都进不去 | 挂账"列存 VECTOR 列全链工程"（建表校验→块构建→读侧→索引接入，独立立项），非本批可闭环 → **BATCH-46 已立项 plan59 承接，缺口清单经亲验复核修正**（②③为部分成立：`from_values` 的 fill_vector 臂与读侧 get/scan/JSON 出口已在，真缺口=写侧半段+zone_map 统计+索引钩子，见 plan59 §2） |
| plan46 嵌套帧 enc 13/14 | **实态修正**：pks-format 参考读侧**早已完成**（`decode_nested` 真递归 + spec_drill 字节级测试——此前 roadmap 登记为"待做"系误判）；引擎读臂/写臂对 enc 13/14 零消费（grep 实证），集成落点 `pax_io_v5.rs` **在同事 WIP 面（batch-15 十四期）** | ✅ 盘点修正；引擎集成待同事窗口 → **BATCH-46 勘误：本行"零消费（grep 实证）"亦系误判**（grep 二进制假阴性），引擎侧读写臂已于 09-20 commit `d5ff0c68`（batch-4b）落地，阻塞不存在，该项**结案**（plan46 v1.15） |
| plan50 WP2 soak | **出账确认丢失 + 启动就绪**：9-13 23:0x 重启起跑的 Multi-Raft 24h 档至今零出账记录（结果丢失）；盘点发现单机 24h 已闭环（soak_24h_20260830.md）+ Multi-Raft 1h 模式 M2 达成；启动命令整理入 plan50 头注 | ⏸ 实跑需 24h 独占窗口+内存门，待用户排夜间档 → **BATCH-46 勘误：本行"启动就绪"不实**——`--test soak_multi_raft` 目标不存在、框架无 `#[ignore]` 测试，真实前置=Task 2.1 拓扑扩展（plan50 头注 BATCH-46 勘误段） |

## 验证门

- [x] pks-crypto batch 测试 3/3（crypto-gm 面）；crypto 全量 792/792
- [x] pks-executor index_ops 3/3（含新批量语义测试）；aggregate 36+21
- [x] 早前窗口全量：storage 1287、executor 1035/1037（2 失败=过期断言已修，见下）
- [x] 根包全 feature check 绿（本轮 SM9/index_ops 改动后）
- ⏸ executor 全量回归复跑被同事 storage 实时编辑中间态两度打断（E0609/E0599 环境窗口事件，plan57 同款）——定向测试全绿，全量待窗口后补跑

## 过程注记

1. **过期断言修正**：`unimplemented_operation_returns_err`（09-19 写）断言 VectorCompact 重放落 B80 兜底臂——真实现后来上线（幽灵表 → Ok "vector index not found"），断言已改写为"重放抵达真实现且不落兜底"。干净 HEAD worktree 复验发现 HEAD 提交（batch-35~40）的 executor 测试域**本就编译不过**（`arrow_batches` 未定义），佐证失败与本批无关。
2. **环境窗口两次撞车**：本轮 executor 回归两度被同事 pks-storage/executor 实时编辑中间态打断（编译错误随重跑消失/漂移）——与 plan57 B25/26/B28 同性质，按纪律未杀同事进程、等待+登记。
3. 四项中两项（Task 2 / soak 实跑）**不具备本会话完成条件**，做的是边界澄清+就绪准备而非假完成；两项落地（SM9 并行化 / plan49 Task 1）均带语义等价测试。
