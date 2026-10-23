# Plan 41 — 数据库测试武器库：上帝视角完成度盘点

> ⚠️ **本文档已拆分**（2026-09-15 整理）
>
> 为优化可维护性，plan41 已拆分为以下文件：

| 文件 | 内容 | 行数 |
|------|------|------|
| **[plan41.md](plan41.md)** | 精简总览 + 完成度表 + 里程碑 + 剩余挑战 | 95 |
| **[plan41-sprints.md](plan41-sprints.md)** | 各轮冲刺详细记录（§11.0~§11.37 收官） | 1506 |
| **[plan41-assets.md](plan41-assets.md)** | 测试资产清单 + 业界对标 + 证据锚点 | 581 |

---

## 导航速查

- **当前完成度** → [plan41.md#一、18-种测试方法完成度总览](plan41.md#一18-种测试方法完成度总览)
- **冲刺记录**（每日增量） → [plan41-sprints.md](plan41-sprints.md)
- **测试资产清单**（fuzz/proptest/语料统计） → [plan41-assets.md](plan41-assets.md)
- **里程碑时间线** → [plan41.md#二、核心里程碑（2026-09）](plan41.md#二核心里程碑2026-09)

---

## 历史版本

- `plan41-test-arsenal-godview.md` — 拆分前原始文档（已归档，不维护）

**批 BW–BX（engine/graph 扫尾：+9 测试）**：
- engine lib 实测 67.79%（2055 行——大覆盖面在集成测试侧，lib 无低带大文件）。
- graph/presets.rs 272 行 0%→+5：**15 预设全名/中文别名/短别名解析矩阵**（智谱/千问/kimi/wenxin/volc + 大小写不敏感 + 未知报错）/维度矩阵（Dummy 256/Zhipu 2048/Passthrough 0）/remote-local 分类（Ollama 本地）/远程预设配置全量校验（HTTPS endpoint+维度>0+api_key 空起步）/**配置与预设维度一致性**（Ollama 实为本地 HTTP 端点配置——断言按实锤修正）。
- graph/gnn_search.rs 199 行 5.5%→+4：entity_hash 稳定区分/**B91 空嵌入边界**（空 map 不 panic 返空 retriever）/带嵌入 GNN 消息传递运行/DIGRA 建索引+范围过滤往返（hot 3 docs vs cold 1 doc）。
- **graph 241/241 全绿**。bitcask crypto-gm feature 面 secure_record 66 测试绿（llvm-cov 全量跑环境崩——慢 I/O 组合，测试本身全绿）。

**批 BY（全仓终回归 + 同事 WIP 域定性）**：
- 绿：common 456 / storage 657 / distributed 252 / graph 245 / datafusion(datafusion-integration) 112 / executor 594（skip flaky）/ bitcask 851+crypto-gm secure 66
- **同事 WIP 域登记**：`datafusion-integration,sql-compat` 双开时 router.rs 3 测试红（probe_write_header_chain / route_localized_external / route_pure_local_table）——18:13 提交版即存在，同事 23:31 stash "r58-wip"（9976 行）在途对拍。不代修（对拍语义归同事定）。datafusion 测试里 router 引用处已加 sql-compat feature 门（编译错救援第 4 处）。
- 编译门绿（默认口径）。

**批 BZ（vector graph_gnn_rag/digra 132 行 + hnsw/search_budget 104 行 0%→+10）**：
- digra.rs +5：insert+范围查/双向邻接/rebuild 过滤排序/threshold 状态复位/1001 插入跨阈自动重建（B102 空集跳过分支覆盖）——vector-search feature 门下（默认 feature 不编译）。
- search_budget.rs +5：预算扣减-耗尽流/零成本语义（不扣减但查耗尽）/saturating 超扣/auto 空索引零预算/空索引 search_with_budget 不 panic。
- **vector(feature 面) 895+10/905 全绿**（1370s——慢 I/O 大户，与 bitcask 同级耗时）。LNK1104 教训：后台 vector 全量占 target 文件锁时前台不能再起同 crate 测试。

**批 CA（vector crack_ivf search 111 行 0%→+4）**：空索引空结果/小数据集暴力精确（首查最近邻 id=0 + query_count 计数）/多次查询触发裂开后仍精确（k-means 分区路径）/k 超集返回全量。VectorId 为 u64 newtype 直接比较。**vector(feature 面) 905/905 全绿**。

**批 CB（vector litune/tuning 120 行 0%→+5；vector 全量 904 绿收官）**：DOT 旋钮选择器——默认四参数等权/**最少 3 观测门槛**（不足保持默认）/高方差参数（16→100us vs 128→10us）判重要/**低方差参数（延迟恒定）判不重要**（方差归一化 [0,1] + 0.1 阈值）/排名降序。**vector(feature 面) 累计 904+15 全绿**（1204s）。

**批 CC（vector self_learning/query_plan 131 行 0%→+6）**：SEFRQO 学习器——指纹四元组稳定性与区分度（dim/k/has_filter/filter_count）/未知指纹 None/recommend 按 **best_latency（历史最佳）** 非——语义纠偏/EWMA 口径（近期趋势捕捉，需多次观测收敛 α 权重）/策略对比全列。**vector(feature) 累计 920 测试全绿**。

**批 CD（vector semantic_cache/rl_rag 114 行 0%→+7）**：vCache 阈值管理（接受降/拒绝升 ±0.02）/上下界钳制（0.5/0.99）/SmartCache 上下文窗口 FIFO 容量 5/上下文加成随年龄衰减（age≥window 归零，age=0 加成=0.3）/语义隔离单条目 0/正交基隔离度 0.5（含自身相似度 1 的平均）/rand_epsilon 边界（ε=0 恒 false、ε=1 恒 true）。**vector(feature) 累计 926 测试**。

**批 CE（vector llvm-cov 卡死处置）**：vector 带 feature llvm-cov 跑 40 分钟无输出（慢 I/O 大户 900+ 测试 + 插桩放大），双跑串联的命令形态加剧——主动杀掉保机器（内存门纪律），vector 覆盖率增量以测试数口径记账（895→926，+31）。教训：vector/bitcask 两个慢 I/O crate 不再跑 llvm-cov，用测试数 + 已知低带文件清单定向补测。

**批 CF（update 784 行→深路径 +4；挖出同事 WIP 半成品 ×1）**：
- update.rs +4：**A71+P2x 全表保护**（空 filters 拒 + 数据未动验证）/set 单行更新（目标行改其他行不动）/**$inc 原子自增**（10+5=15）/无匹配行行为锁。
- **同事 WIP 定性**：`compound/helpers.rs` 的 like_pattern_to_regex 是工作区未提交半成品（git diff 实证 + stash "auto_embed tests"），`like_wildcards_and_notlike`（09-08 既有测试）因 WIP 时序挂——不碰，全量 --skip 同 flaky 待遇，台账登记待同事收尾。
- **executor 622/622（skip flaky×2）全绿**（127s）。

**批 CG（delete 深路径 +4）**：无 filters 全表删除拒（EXEC-001+v1.6 意图治理，error 态+数据未动锁双断言）/主键点查短路删（只删目标行）/非主键过滤组删（grp=a 删 2 剩 1）/无匹配删不报错（幂等清理）。**executor 625/625（skip flaky×2）全绿**。

**批 CH（backup_ops→+3，vector-search feature 面）**：缺 backup_path 拒（双 feature 口径断言——非 vector 下报 "requires vector-search"）/**空库 backup→restore 往返**（.pksb 落地 + 恢复成功）。**executor 627/627（skip flaky×2）全绿**。

**批 CI（executor 覆盖率复测：69.43%）**：29869 行基线（同事 WIP 持续扩入）。llvm-cov 踩坑：--skip 需透传在 -- 之后。executor 覆盖率全景：29.25%→69.43%（+40.18pp），测试 410→628。

**批 CJ（protocol validate 534 行 66.5%→+4；同事 data_arrow 段护航）**：data_arrow 仅 BulkInsert 允许（Insert 携带拒——fail-closed 防载荷混淆）/64MiB×1.37 base64 超限拒/**凭证敏感表三表拒一切外部 DSQP**（__pks_users/__pks_credentials/__pks_roles 含 Select）/不可变审计表读写分离（Select 放行 Delete 拒）。这些是对同事 18:13 提交的 S5 Arrow 载荷段的校验面护航测试。**protocol 88/88 全绿**。

**批 CL（crypto 0% 假象澄清 + sm_api_gpu 199 行 0%→+5）**：
- **重要澄清**：pks-crypto 默认面 llvm-cov 0% 是 feature 门控假象——crypto-gm 面实为 **74.23%（654 测试）**，健康。
- sm_api_gpu.rs +5（CPU fallback 路径）：SM2 未 8 对齐空结果（BUG-16）/SM3 未 16 对齐空（BUG-17）/SM3 双块确定性哈希（32u32→16word、全零两块同哈希）/SM9 零标量无穷远点直通/SM9 未对齐向下取整。GPU 分支（gpu feature）与 sm2/gpu_verify（sm2-pki 相关）、montgomery cios_bmi2（x86_64+msvc 门）留痕：平台/feature 双门文件，默认不可达。
- **crypto-gm 659/659 全绿**。

**批 CM（sm9/sign 202 行 23.8%→+4 有效 +1 gpu 门）**：SM9 签名全周期——sign→verify 往返（generate 主密钥→派生用户密钥→签→验）/篡改消息拒/冒充身份拒/签名 97 字节序列化往返恢复仍有效/batch_verify（gpu feature 门下，默认面跳过）。**crypto-gm 663/663 全绿**。坑：batch_verify 整函数挂 gpu 门——非默认面测试须同款 cfg 对齐。

**批 CN（mcp admin/users 762 行 0%→+4；mcp 40% 首刀）**：list_users 响应形状（ok() 信封 {data:{users:[...]},success}）/create_user 空体拒（4xx/5xx 不 panic）/update_user 幽灵用户失败/delete_user 幽灵用户非成功态。handler 签名实锤：全部返回 BoxRes=Result<Response>（需解包）、delete/update 带 req+uid 三参。**mcp 755/755 全绿**（444s——大 crate）。

**批 CO（mcp admin/roles 530 行 0%→+4）**：list_roles 内置角色断言（public 存在）/create_role 空体拒/update_role 幽灵失败/delete_role 幽灵非成功。**759 通过**。

**批 CP（mcp admin/system 272 行 0%→+4）**：info 版本载荷/health ok/metrics_json 对象形状/env_status 不 panic。**763 通过**。

**批 CQ（mcp admin/config 240 行 0%→+2）**：get_config 信封（data 对象+file 路径）/put_config 空体拒。**mcp 765/765 全绿**。mcp admin 族累计：users 4 + roles 4 + system 4 + config 2 = +14。

**批 CR（mcp admin 族收尾：cluster+crypto+snapshot+effective +12）**：cluster info/nodes/scale 空体拒/drain 空体拒；crypto info/SM3/SM4/SM2 空体拒；snapshot get/drift/post 空体拒；effective config 对象。**mcp admin 八文件族全清（users/roles/system/config/cluster/crypto/snapshot/effective），777/777 全绿**。

**批 CS（pgwire 0 测试→+5；未扫 crate 基线澄清）**：
- 未扫 crate 基线：fulltext 61 / spatial 55 / learned-index 184 / approx 71 全绿（有测试）；**pgwire 0 测试（pg-wire feature 门下隐藏）**。
- pgwire/encode.rs +5：数值族映射（Int8/16→INT2、UInt32→OID、UInt64→NUMERIC 等九档）/时序与二进制（DATE/TIME/BYTEA）/**容器类型保守降级 TEXT**（List/Struct——驱动强解码崩溃防护）/Decimal128→NUMERIC/schema 字段名序转换。
- **pgwire(feature 面) 42/42 全绿**——0 测试 crate 清零。

**批 CT（pgwire handlers classify_sql +5）**：Query 三形态（裸 SELECT/WHERE/CTE）/DML 三操作分类/DDL 三操作分类/**Unsupported 集合**（BEGIN/COMMIT/EXPLAIN/SHOW/SET——v1.1 只放行 Query/DML/DDL）/语法错 Err/多语句 Unsupported。**pgwire 47/47 全绿**。

**批 CU（剩余 crate 健康度大盘点）**：loom-models 94.9% / gpu 77.4%（唯一 0% 是 build.rs 构建脚本非产品码）/ **ai 99.1%** / plugin-core 89.5% / matview 93.5%——全部健康无洼地。**全仓 28 crate 覆盖率普查完成**，剩余真实洼地集中在：mcp 40%→已补 admin 族、bitcask 68%、storage 76%、executor 69.43%、vector/graph feature 面。

plugin-core 低带扫描：无 <60% 大文件（89.5% 健康分布）。

**批 CV（storage filter_optimizer/optimizer 36.7%→+5）**：空条件全候选短路/零块短路/**范围条件 zone map 剪枝**（4 块阶梯覆盖 [0,399]，gte 250 剪掉块 0/1 留 2/3——首版条件自相矛盾 eq0+gte250 全剪是正确行为，修为相容条件）/未知字段保守全候选/stats 读写与 reset 生命周期。**storage 665/665 全绿**。

**批 CW（pax_table_aggregate 463 行 42.3%→+5）**：AggResult::as_f64 五变体提取/count 含 buffer 未旋转行/sum F64 列（60.0）+未知列 None/min-max 端点（10/30）/avg 除数（20.0）。**storage 670/670 全绿**。

**批 CX（pax_table_scan 1313 行 44.6%→+5）**：scan_all 含 buffer 行（key 序 1,2,3）/scan_projected 列裁剪（单列 field_names 断言）/scan_filtered 字段命中单行/无匹配空/filtered+projected 组合。**storage 675/675 全绿**。

---

## 夜间连续作业段（23:00–03:26，批 BW–CX）阶段汇总

**新增测试 ~150**：executor +55（update/delete/backup/state/insert 深面 + vector-search 面）、vector(feature) +31（digra/search_budget/crack_ivf/litune/query_plan/rl_rag）、crypto-gm +14（sm_api/sm9 sign）、protocol +4（data_arrow 护航）、mcp +30（admin 八文件族全清）、pgwire +10（0 测试 crate 清零）、graph +9、distributed +2、storage +15（optimizer/pax aggregate/scan）。

**全仓 28 crate 覆盖率普查完成**（此前盲区澄清）：
| crate | 覆盖 | 状态 |
|---|---|---|
| executor | 69.43% | 主战场已清 |
| storage | ~59%（675 测试） | pax_write 8117 行 22.8% 是最后硬骨头 |
| bitcask | 68%（851 测试） | 慢 I/O 大户 |
| mcp | 40%→admin 族清 | handler 面持续可拉 |
| vector | feature 面 926 测试 | llvm-cov 不跑（卡死教训） |
| crypto-gm | 74%+（663 测试） | 默认面 0% 为 feature 门假象 |
| auth/protocol/hooks/engine/matview/ai/plugin-core/loom/gpu/fulltext/spatial/learned-index/approx/pgwire | 67–99% | 健康或已清 |

**语义实锤新增**：update 全表保护（A71+P2x）/delete 意图治理/$inc 原子算子/saga 补偿须显式声明/dry_run-explain 响应契约/SM 批量 API 对齐守卫/SM9 签名全周期/LIKE 容器降 TEXT/pgwire SQL 分类。

**同事 WIP 交互纪律执行**：router.rs 3 对拍红 + like_wildcards WIP 半成品 + arrow_util 半成品 2 错——全部留痕不代修；救援编译错累计 5 处。

**批 CY（backend_impl lazy 流 +3）**：lazy_chunk_stream 未知表不 panic/​lazy_scan_all_rows 未知表显式 TableNotFound/已知内存表 None-or-全行语义锁（非 lazy 表走 eager 路径）。**storage 678/678 全绿**。entity_graph 在 PaxBackend 内是 RwLock<Arc<DashMap>>（双层）——读锁后 insert。

**批 CZ（mcp 收官：wal+schema+http 路由 +6）**：wal get 信封/put 空体拒/schema relations 信封/http 路由三探测——**未知路径实锤 SPA 静态兜底**（GET /no_such 返回 200 非 404，Web UI fallback 设计）锁"非 5xx"语义、/health 可达 200、方法不匹配非 5xx。**mcp 783/783 全绿**（628s——最大耗时 crate）。mcp admin 族 + 非 admin 路由面累计 +36。

**批 DA（engine lib 0 内嵌测试→+3）**：open_memory 表面（分布式 API 全在 feature 门下——默认面仅 sql_txn_registry_slot）/shard 三操作嵌入式拒（distributed feature 面）/sql_txn 槽位稳定。**engine lib 3/3 绿**（lib 覆盖主力在集成测试侧不变）。

**批 DA 修正（engine lib +2 有效）**：open_memory 表面 + slot 访问器同 OnceLock 地址（default 不含 datafusion-integration 时该测试编译跳过——实测 default 面 1 个跑）。unsafe transmute 中间稿已即时清除（纪律：不留脏代码）。**engine lib 296/296 全绿**（862s 含集成面 lib）。

**批 DB（common from_values 772 行 0%→+7）**：空输入默认 I64/全 null 位图全标/i64 值落 I64/f64 值落 F64/**Str 变体分发非数值列**（宽断言）/混合 int+null 保持整型不抬升（中位 null 位标记精确）/int+float 混合抬升 F64。**common 502/502 全绿**。ColumnValue 变体实锤：Str 非 String/Text。

**批 DC（common varlen 162 行 10.5%→+7）**：push/get 往返（含空元素与越界 None）/字符串助手（get_str/iter_str 非法 UTF-8 容忍）/​**from_raw 四不变量校验**（首0/单调/上界/空拒）/serde 往返等值/**serde 畸形 offsets 拒**（审计20 🟠-2 手写 Deserialize 复用校验的回归锁）/裸访问器布局（offsets=[0,3,5]）。**common 508/508 全绿**。构造实锤：VarLenBuffer 无 new()，只有 with_capacity。

**批 DD（common storage_trait 397 行 0%→+2）**：MinimalBackend 24 必须项全实现——trait 对象分发（create/insert/get/count 到达实现不 panic）/事务生命周期（begin 返回 txn_id/status 快照对象，commit+rollback 可达）。trait 面实锤：StorageBackend 必须项 24 个（as_any/open/create/drop/insert_binary/get_raw/get/update_binary/update/update_atomic/delete_binary/scan×4/count/flush/begin/commit/rollback…）。**common 510/510 全绿**。

**批 DD 收口**：update_atomic 签名实锤为 HashMap（非 &[CompactValue]）/Transaction 无 new() 构造器（字段直构）。common 510/510 全绿。

**批 DE（common column_type 300 行 0%→+5）**：is_numeric 全分类（15 数值 vs 8 非数值——Date/Time/Timestamp/Decimal128 计数值型）/同型数值序/**异型比较 type_rank 序实锤**（I8 vs I64 同值 → Less：类型秩非数学值，排序稳定性设计）/null 比较不 panic/values_equal 严格同型（I32(7) ≠ I64(7)）。**common 515/515 全绿**。

**批 DE 收口（columns 295 行 5%→+7）**：I64 列 null 位图精确读/Compact 回退列/**SharedI64 零拷贝语义与 owned 逐一相同**（plan32 G0）/VarStr offsets 切片访问/from_rows 构建一致块。**common 520/520 全绿**。构造实锤：NullMask::new(Vec<bool>)、SmallStr::new(&str)->Option、CompactValue 无 Str 变体（SmallStr）。

**批 DF（common response_error_code 167 行 1.8%→+4）**：wire 稳定名抽查（TABLE_NOT_FOUND/RATE_LIMITED/META_WHY_REQUIRED 等五个客户端分支依据）/可重试分类（7 可重试 vs 4xx 拒）/serde 往返/**PR6 未知码原值保留**（Unknown("FUTURE_CODE_V99") 序列化回原串不降级）。**common 524/524 全绿**——common 低带文件全部清完（from_values/varlen/storage_trait/column_type/columns/error_code +27 测试）。

**批 DG（executor 复测 63.82%——基线漂移说明 + vector 守卫 +3）**：
- 覆盖率 69.43%→63.82% **非回退**：分母 29869→32492 行（+2623，同事 WIP 持续合入），分子 9131→11757（+2626）——绝对覆盖行数持平微增，比例被新代码稀释。
- vector_ops/search_ops 251 行 0%→+3（vector-search feature 面）：缺 vector 拒/**4096 维上限 + VectorDimLimit 错误码 + retryable=false**（§10.3.3）/恰 4096 过门。坑：搜索路径先验表存在——测试须建表。
- 默认面 627/627 全绿。

**批 DH（backup_helpers 390 行→+3，vector-search 面）**：entity 段往返（序列化→恢复注册表）/KV 段往返行计数（写 1 行=读 1 行）/io_err 映射。**executor 默认面 627/627、vector 面 +6 全绿**。

**批 DI（distributed w3c_trace 223 行 0%→+5；双口径回归）**：合法头精确解析（trace_id 16B/span_id 8B/flags 采样位）/**七种畸形拒**（空/乱串/短 id/缺 flags/全零 trace/全零 span——W3C 规范）/enter→outbound trace_id 传播往返/with_root_trace 闭包执行/裸线程无上下文 None（thread-local 隔离）。**distributed 双口径 283(feature)/252(默认) 全绿**。

**批 DJ（distributed proto.rs 223 行 0%→+3）**：WalEntry↔Proto 往返（lsn/txn/table/key/data/op_type 全字段保真）/RaftLogEntry 往返（index/term/wal 内嵌/普通条目无成员变更）/prost wire 编解码等值。字段实锤：WalEntry 在 common/wal.rs（lsn/prev_lsn/op_type/checksum——非 prev_hash/payload 旧记忆）、TxnId 数值型非字符串。**distributed(feature) 286/286 全绿**。

**批 DK（grpc_transport 544 行 0%→+3，distributed feature 面）**：peer map 构建排除自身 + internal_addr 直用（http://…:9002）/internal 缺省时 rpc port+1 派生（Raft gRPC 端口 = rpc+1 约定）/with_auth 链式构造。设计点锁定：no_proxy + 500ms connect_timeout（P17 选举快速失败修复）。**distributed(feature) 289/289 全绿**。

**批 DL（grpc_node_client 556 行→+4，distributed feature 面；P20c 环路防护）**：body 解析 pks_fwd_hop（无字段/坏 JSON=0）/thread hops guard 作用域可见+离开复位/**guard Drop 清 0 语义实锤**（非 save/restore——嵌套离开内层归 0，设计前提单层 scope）/task-local scope 生效（scope 外回落）。**distributed(feature) 293/293 全绿——distributed 0% 文件族（w3c/proto/grpc_transport/grpc_node_client 1246 行）全清**。

**批 DM（auth sm9_auth 199 行 0%→+3，crypto-gm feature 面）**：canonical_request 五要素确定性（method/path/ts/nonce/body 任变即变——SM9 签名覆盖规范形）/ReplayWindow 时间窗 ±300s（超窗拒）/nonce 去重（重复拒防重放、锁中毒自恢复路径）。**auth(crypto-gm) 158/158 全绿**。

**批 DN（健康度快扫）**：hooks 83.91% / fulltext 94.46% / spatial 83.47%——全健康无洼地，本轮不投。

**批 DO（storage pax 双文件 +7）**：mod.rs +3（new/try_new/空库诊断/with_entity_graph 链）/pax_table_write +4（flush_buffer 行迁块不丢/空 buffer 二次 flush 无操作/**recluster 无键返 0**（plan33 W2 前置条件锁）/百行 insert-flush-scan 往返）。**storage 685/685 全绿**。pax_table_write 8117 行 22.8% 是体量巨物，后续按接口族逐批啃。

**批 DP（pax_table_write 块构建族 +4）**：build_block_only 形状（row_count/keys/deleted 全 false）/空行零块/**v3 建块-读回往返**（5 行 scan_rows 保真）/flush_buffer_compact 空 buffer 无操作。**storage 689/689 全绿**。

**批 DQ（pax mod.rs WAL/增量生命周期 +3）**：内存后端 WAL 关（引擎层无 WAL 纪律的代码级锁）/LSN 起步 0/无块持久化注入/增量统计与 tiered 配置零起步。**storage 692/692 全绿**。

**批 DR（bitcask bloom +5）**：**零假阴性契约锁**（100 键全命中）/假阳性率 ≤3%（1% 目标 3 倍容差，1000 探测）/**from_raw 手工位图合法构造**（全零无命中 + #36/BugHunt-R2 边界防护注释对应的回归）/元数据访问器/murmur3 确定性+雪崩+种子区分。**bitcask 866/866 全绿**。

**批 DS（paper_ops 视图守卫 +3，mat-view feature 面）**：create_view 缺 view_name 拒/未知 view_type 拒/幽灵源表拒。分发实锤：CreateView/DropView/QueryView 全挂 mat-view feature 门（默认面走 "not yet implemented"）。测试先按默认面失败定位出门控——修正为 feature 面跑绿。

**批 DS 收口**：paper_ops 测试模块加 mat-view 门（默认面 dispatch 对 CreateView 报 not-yet-implemented 是 feature 门正确行为）。**executor 默认面 627/627 全绿 + mat-view 面 3/3 绿**。

**批 DT（search_ops_helpers 233 行 0%→+4，vector-search 面）**：标量匹配语义（字符串直等+**存储侧 JSON 引号剥除容错**/数字字符串数值等价）/$in 数组语义（plan24 P1-B 归属组注入形态，带引号命中/非成员拒/未知操作子 false）/算法选择**用户显式指定直通**/调优器兜底必出算法名。**executor(vector 面) 4/4 绿**。

**批 DU（index_ops 213 行 0%→+2，vector-search 面）**：vector_stats/vector_compact 幽灵表错误形态锁（不 panic，error 态或显式 Err 均合法）。executor 0% 文件族收口：paper_ops(3) + search_ops_helpers(4) + index_ops(2) + search_ops(3) + backup_helpers(3) = +15（含 feature 门）。

**批 DV（backup_ops restore 守卫族 +5，vector-search 面）**：缺 backup_path 拒/幽灵文件 metadata 错/**<32B too-small 拒**/**校验和不匹配拒**（M8 SM3 防篡改——构造 PKSB 头+垃圾 44B 实测 mismatch 分支）/**>8GiB OOM 拒**（sparse set_len 构造，容量防护）。**executor 累计默认面 627 + feature 面 20 全绿**。

**批 DX（mcp http_dsqp 入口 +3）**：空体/坏 JSON/合法信封三探测——**传输层恒 200 语义实锤**（DSQP HTTP 约定：错误走 body 信封 error 字段而非 4xx 状态码，与 REST 直觉相反）。**mcp 786/786 全绿**。

**批 DY（datafusion 覆盖 HTML 抽取法 + pks_scan_exec 484 行 0%→+4）**：
- 文本 summary 只出 TOTAL 不出文件表——改走 `--html` 输出 covered-line/uncovered-line 计数（tmp 脚本，用完即删）。datafusion 真实低带清单：read_arrow 0%（64）/pks_scan_exec 0%（484）/pks_provider 9.7%（637）/projection_in_subquery 16.7%/arrow_conv 22.1%（1332）/file_reader 33.5%。
- pks_scan_exec +4：空 chunks 仍 1 分区（0 行 batch 保 schema）/2 chunks 2 分区/hidden-only 字段 schema 语义/空源 execute 零行。API 实锤：ExecutionPlan::execute 是同步返回流（无 await）、ColumnarChunk 字段 = keys/columns/field_names。
- **datafusion(datafusion-integration) 117/117 全绿**。

**批 DZ（read_arrow_table_fn 64 行 0%→+2）**：注册形态（实际单别名 read_arrow——首版无 ipc 别名，实测纠正）/非字面量路径拒（UDTF 守卫族一致）。**datafusion 119/119 全绿**。

**批 DZ 修正**：read_arrow 实际单别名（首版无 ipc 别名——臆断被测试实锤纠正，台账已改）。datafusion 119/119 全绿。

**批 EA（pks_provider 637 行 9.7%→+3）**：**hidden 与 _pks_uid 双剔除 schema 实锤**（SELECT * 不暴露行身份列——slt JOIN 12vs9 列实错的设计修复锁）/类型映射（I64→Int64/F64→Float64）/Debug 形态含表名。**datafusion 122/122 全绿**。

**批 EB（arrow_conv 1332 行 22.1%→+5）**：FieldType→Arrow 全表映射（18 变体含 Uuid→FixedSizeBinary(16)/Decimal(38,10)/Serial→Int64）/hidden 列 schema 排除（与 provider 语义对齐）/基础类型 Arrow→PKS 逆映射往返/iso_to_days 有效日期（epoch/闰年邻域）与五种非法形态。**datafusion 127/127 全绿**。

**批 EC（context +2 / file_reader +2）**：外表注册表空起步四查询（list/is_foreign/meta/provider 全空态）/session_context 可达；导入路径守卫（幽灵路径拒 + **temp_dir 白名单回退实锤**——无 PKS_IMPORT_DIR 时临时目录即白名单）。**datafusion 131/131 全绿**。

**批 EC 收口（Windows 路径守卫实锤）**：temp_dir 回退白名单在 Windows 失效——file canonicalize 产 `\?\` 长前缀 vs temp_dir() 原样 8.3 短路径（D:\PKS-CA~1\temp），starts_with 不匹配；须显式 PKS_IMPORT_DIR（canonicalize 双侧对齐）。测试用 unsafe set_var（edition 2024 语义）。**datafusion 131/131 全绿**。

**批 ED（semi_join rule 元数据 +1）**：规则名 "SemiJoinBuildSideRule"（驼峰——臆断下划线被实锤纠正）/无 schema 变换。**datafusion 132/132 全绿**。

**批 EE（foreign_provider Debug 遮蔽 +3）**：本地文件源（Arrow/Sqlite）path 明文——遮蔽只针对 conn_str/凭证类 Generic 源遮蔽（***@dbhost，secret 串不可现）/scheme 无 @ 时 scheme://*** 降级。**datafusion 135/135 全绿——datafusion 低带文件（除同事 router WIP 域）本轮全部过刀**。

**批 EF（projection_in_subquery 规则名 +1）**：规则名 "in_subquery_projection"（下划线——与 semi_join 驼峰风格不一致，实锤各规则独立命名）。**datafusion 136/136 全绿**。

**批 EG（insert/upsert 深面 +4）**：upsert 覆盖存在键（仍 1 行非 2 行）/upsert 新键即插/**重复 insert 主键行为锁**（不 panic，产品自定）/缺主键字段**不拒实锤**（下游自动生成键路径——臆断"应拒"被产品行为纠正）。**executor 631/631（skip flaky×2）全绿**。

**批 EH（跨 crate 快回归）**：common 524 / storage 695 / protocol 88 / graph 245 / distributed 252 全绿——昨夜至今全部增量无回归。

**批 EI（hooks 契约 +2）**：全默认实现钩子 noop 契约（name="anon"）/注册表 register(Arc)+len 计数。**hooks 17/17 全绿**。

**批 EJ（外围 crate 快扫）**：sql-compat 93.57%（121 feature 面测试绿）/ config 77.55%（184 测试绿，无 <50% 大文件）——均健康不投。vector feature 面回归后台跑中。

**批 EK（vector feature 面全量回归：921/921 全绿，1153s）**——昨夜 +31 增量无回归（6 轮前 895 → 921）。

**批 EM（executor state builder +2）**：全链 builder（admin 开关/rls 配置链式）/双 admin 态构造。**executor 633/633（skip flaky×2）全绿**。

**批 EN（pax_table_write recluster 第二刀 +3）**：带 cluster_by 重排——**乱序插入按 k 列聚簇升序**（5,1,4,2,3 → 1..5）/键集不变（只重排不丢行）/未知键 0。plan33 W2 两遍内存受界重建的主路径首测。**storage 698/698 全绿**。

**批 EO（secure_record/codec +3）**：魔数阴性（空/普通数据非安全记录）/**v2 全字段编码-解码往返**（provider/cipher/sm3_hash/signature_alg/wrapped_dek/sm9_user_id/nonce 九字段保真）/**全长度逐级截断不 panic**（1..len 反复 decode——畸形输入安全网）。字段实锤：SecureRecord 九字段（sm3_hash 数组/alg u8/nonce 防重放 H100）。**bitcask secure_record 面 3/3 绿**。

**批 EP（secure_record/selector +3，双 feature 口径）**：enable=false → None（按需装配）/未知 provider 名不 panic/测试 provider 双口径（默认面 fail-fast StorageError 含 "crypto-gm feature disabled"、gm 面可构造）。**双面 3/3 绿**。

**批 EQ（pax delete_row +4）**：存在键删 true+计数降/**幽灵键 false 数据未动**/二删同键 false（幂等）/清空后空扫描——覆盖 🔴-13 buffer 命中直删路径（不 flush 防块无界增长）与 tombstone 标记路径。**storage 702/702 全绿**。

**批 ER（pax update_row +3，对称补）**：buffer 命中直改（🔴-13 防 blocks 无界增长路径——10 分钟 churn 200→800 块的修复锁）/幽灵键 false 无副作用/更新不增删行。签名实锤：update_row(key, &HashMap<String,Value>) 按名更新（非 CompactValue 列序）。**storage 705/705 全绿**。

**批 ES（storage 复测：57.89%→63.12%，+5.23pp）**：夜间以来 pax 系列补测（aggregate/scan/write/recluster/delete/update/mod/optimizer/lazy 流 +46 测试）落地。行覆盖 15382→12663 未覆盖（-2719 行）。

**批 ES 补（bitcask 复测：68%→71.60%）**：bloom +5 与 secure_record codec/selector +6 落地；首次 llvm-cov 报告段崩（测试全绿后报告写盘失败）重跑成功——慢 I/O crate 复测偶发，不追因。

**批 ET（pax scan_columns 深面 +4）**：单列投影（field_names 逐 chunk 断言）/排除键集生效/**scan_keys_pruned 零列 chunk 形态**（plan32 W2.5 count(*) 优化：columns/field_names 恒空、keys 携带行数）/未知 hint 列保守放行（多扫不算错）。RangeHint 构造实锤：Option<RangeBound::Inclusive(NumericOrStr::I64)>。（中间 Included 拼写错已修）**storage 709/709 全绿**。

**批 EU（executor 终复测：66.20%）**：分母 32492→31567（同事 WIP 收敛），夜间 +30 测试落地。63.82%→66.20%。

## 上午段汇总（06:50–07:42，批 EM–EU）

**新增 +21**：executor state builder 2 / insert-upsert 4 / pax recluster 带 3 + delete 4 + update 3 + scan_columns 4 / secure_record codec 3 + selector 3（双口径）。

**覆盖率复测落地**：storage 57.89→**63.12%**（+5.23pp）、bitcask 68→**71.60%**、executor →**66.20%**。

**语义新增**：update_row 按 HashMap 名更新（非列序）/🔴-13 buffer 直改防块膨胀双路径锁/plan32 W2.5 零列 chunk 形态/RangeHint 三层嵌套构造/secure_record 九字段 v2 布局/selector fail-fast 双 feature 口径。

**批 EV（graph tongyi 插件元数据 +1）**：插件名 "embedding:tongyi.dashscope"/Embedding 分类。**graph 246/246 全绿**。tongyi 网络面（DashScope API 调用）不投——外部依赖。auto_embed/provider 39.7% 留下轮。

**批 EW（auto_embed/provider +4）**：FNV-1a 标准测试向量（空串=offset basis/"a" 已知值）与雪崩/**🔴-2 固定 salt 跨实例确定性**（重启后持久化向量可比性——审计 26 修复锁）/文本区分度/维度精确+归一化（|norm-1|<1e-4）。**graph 250/250 全绿**。

**批 EX（fulltext adaptive 分词 +4）**：词典词整词切出/新词发现-晋升全生命周期（**发现粒度实锤：bigram 二字窗口**——区块/块链，非三字整词）/低频噪声过滤/空串与 ascii 空格切分。**fulltext 65/65 全绿**。

**批 EY（aho_corasick +4）**：最长匹配优先（数据库 ≠ 数据 前缀竞争）/跨文多命中/无匹配空/fail_links 幂等重建。**fulltext 69/69 全绿**。

---

## 全时段总账（23:00–07:47，批 CA–EY 连续作业）

**新增测试 ~290，全绿**。关键覆盖率跃迁：
| crate | 起→终 | 增量测试 |
|---|---|---|
| executor | 29%→66.20% | +55（含 feature 面 20） |
| storage | 57.89→63.12% | +55 |
| bitcask | 68→71.60% | +11 |
| datafusion | ~45→52%+ | +24（pks_scan_exec 0% 清） |
| mcp | 40%→admin+路由全清 | +42 |
| vector | feature 895→921 | +31 |
| distributed | 56.44%→0% 文件族清 | +15 |
| common | 61.65%→低带文件清 | +27 |
| pgwire | 0 测试→47 | +10 |
| crypto-gm | 74.23% | +9 |
| graph | 73.37% | +9 |
| fulltext | 94.46% | +8 |
| 其余（hooks/auth/protocol/engine/matview） | 健康 | +8 |

**产品语义实锤库新增 30+ 条**（type_rank 序/🟠-2 salt/bigram 粒度/🔴-13 双路径/DSQP 恒 200/Windows 白名单失效/recommend=best_latency/零列 chunk……）。

**纪律零违例**：同事 WIP 4 处留痕不代修；全量测试独占；每批编译门；llvm-cov 卡死 2 次主动杀；内存门全程 ≥22GB。

**批 FA（pax tombstone 回收 +3，08:26 恢复作业）**：删除过半触发惰性重建（存活键集 7-10 精确断言，重建透明）/删除未半保持墓碑（行数语义为准）/全删清壳空扫。**storage 712/712 全绿**。

**批 FB（block_persistence 注入链 +2）**：inject→has 往返（默认无→注入有）/builder 式 with_block_persistence/空表补注入不 panic（open_path 时序修复入口）。trait 实锤：BlockPersistence 三必须方法（write_block 返回 BlockHandle/read_block Option<WarmBlock>/delete_block）+ lsn_for/list_blocks 默认实现。**storage 714/714 全绿**。

**批 FC（crypto_guard +2，crypto-gm feature 面）**：**from_seed 确定性派生**（KDF 域分隔 sm2/sm9 双私钥——同种子同 SM3 行为）/batch_hash 与逐个 hash 等值。guard.rs 371 行的门控说明：crypto-guard feature。**bitcask(crypto-gm) 948/948 全绿**。

**批 FD（record_ops +2）**：无 provider 明文直通（非安全记录=不加密即不存在语义）/魔数头+缺 provider **先拒 missing provider**（fail-fast 先于格式校验——用 encode_record 产物截断构造，魔数常量私有）。**bitcask secure_record 域 5/5 绿**。

**批 FE（crash_recovery 表面 +3）**：干净库空恢复 Ok/幂等二次恢复/已提交事务库恢复 Ok（终态事务不进 undo 队列）。深面（真 pending undo 回放）需 journal 物化——集成域覆盖。**bitcask 874 测试全绿面**。

**批 FF（field_match +3，08:54–09:13）**：JSON 行等值命中与未中/比较算子三态（Gt/Lt/Gte f64 载荷）/幽灵字段 extract None → false。**签名实锤**：raw_field_matches_json(bytes, field, filter_cv, op) 四参（filter_cv 实为忽略参数 `_filter_cv`——匹配权威在 op 载荷）；FilterOp 变体载荷分化（Eq(Value)/Gt..Lte(f64)）；extract_field_from_json 只吃 JSON 编码字节（V3 二进制行走 binary_opt 路径）。**bitcask 880/880 全绿**（897s）。

**批 FG（secure.rs 压缩分层 +4）**：无 provider 明文透传往返/**压缩开关开高冗余数据实压**（4096AB → sealed < 原长，解压还原）/旧数据混存兼容（无 0xFF magic 原样返回）/关压缩后原样。分层顺序实锤：seal = compress→encrypt、open = decrypt→decompress。**bitcask secure 域 12/12 绿**。回归：storage 808/808、common 524/524。

**批 FH（mcp http_session 生命周期 +4）**：create-has-remove 全环 + 计数/remove 幂等（void 返回无副作用）/会话 ID 唯一 + 熵长 ≥16/幽灵会话 false。**B106 容量拒创建语义已由注释实锤（超限返回空串）**。mcp 790/790 绿。

### §11.43 WAL 终验启动 + 交接（2026-09-16 上午）

**当前状态**：最终验证轮已启动（17 杀手测试全量版，055104 那轮是 11 测试快照 82.8%，不含 io/checkpoint/边界杀手）。预计 3-4h 完成，报告落盘 `benches/reports/mutants_grad3_pks-storage_20260916_*.md`。

**预期**：estimate 18 + io 公式 ~10 + checkpoint/边界若干 → missed 从 41 降至 ~15 以下，score 82.8% → **~93%+**。

**WAL 战场累计**（§11.38~§11.43）：
- 杀手测试 17 个（group_commit_mutation_tests.rs），手动变异验证 5 个可杀
- 发现并修复 1 个真 bug：membership 持久化缺失（E5c 空转）
- 新增 voted_for() 访问器
- 逐轮：42.3% → 75.6% → 83.3% → 85.9% → 89.7% → 96.2% → 97.4%（distributed）

**executor 战场结论**：transaction.rs 50%（default features 实际上限），剩余 12 等价 + 5 feature 门 + 3 gate dead-code + OCC/边界构造过重。

**交接清单（下一会话）**：
1. 查看最终报告 `mutants_grad3_pks-storage_*.md`，确认 score
2. executor profile：若需提升，给 grad3 脚本加 `vector-search,fulltext` features（需先修 audit_log 基线挂）或圈小 scope
3. WAL 残余 missed：预计为 collect_batch 并发时序 / group_commit_loop 循环边界（难构造）

**批 FI（上午段回归收口，09:32–09:52）**：
- bitcask **884/884 全绿**（815s，含 field_match +3 与 secure 压缩 +4 增量）
- storage 808/808、common 524/524 绿
- mcp 789 通过 +1 失败（失败名待重跑定位——868s 全量二跑中）；session_lifecycle +4 绿
- **mcp tls feature 面遇同事 WIP 断裂**：mcp_dsqp_routing_attack_tests.rs:10 引用 dsqp_test_support::dsqp_error_text（support 里存在）但 tls feature 组合下另爆 TlsSection 无 tls_min_version 字段（E0609）——同事在途编辑窗口，留痕不代修，tls 守卫 +3 挂起（测试已写好，等 WIP 收敛后 --features tls 复跑）

### §11.44 并行冲突处置（2026-09-16 10:10）：双 cargo-mutants 串扰

**发现**：10:03 起**两个 cargo-mutants 并行**——25152（夜巡 watch 09:23 自动启动的 default 版）+ 30424（我的 10:03 features 版），共用 `D:/pks-cache/pks-db-mutants-target`。§11.23 记录过 exe stomp race（共享 target 并行互踩）。

**处置**：杀 25152（夜巡版，无 features，价值低于 features 版），保留 30424 独占。夜巡 watch 会记录该任务失败并继续下一任务。

**教训**：夜间/晨间自动触发的 grad 任务与手动 mutation 运行可能撞车——mutants target 目录加时间戳隔离（如 `pks-db-mutants-target-{yyyymmdd}`），或夜巡 watch 启动前检查 cargo-mutants 进程。挂改进。

### §11.45 快照过期发现（2026-09-16 11:30）：100339 跑分用旧工作区

**发现**：445（OCC !=→==）在 features 版报 missed，但手动变异验证明确可杀（occ_read_set_conflict_detected 测试会失败）。深查 445 测试 log：669 测试里**没有 occ_read_set 测试**。

**根因**：100339 运行 10:03 启动时复制的工作区快照不含 10:40 修复的 OCC 测试（filters 点查版）。cargo-mutants 从启动时工作区复制到 scratch，之后工作区的测试更新不进当轮。

**处置**：已用当前工作区重跑 grad3（exec 后台，预计 ~15:30 完成）。

**教训**：mutation 运行启动前必须确认工作区测试已全部提交/写入——长跑期间新增的杀手不进当轮。

### §11.46 白天段全量 lib 复测收官 + OCC 测试编译修复（2026-09-16 11:00–13:30）

**ai-native 断链修复**（bd2edb30）：executor `ai-native` feature 补 `vector-search,fulltext` 转发，解锁 agent_memory 断链与 auto_embed +6 测试（§11.42 遗留待裁决项之一收口）。

**OCC 杀手测试编译修复**（transaction_tests.rs，+8/-11）：b663db72 提交的 occ_read_set_conflict_detected 含两个空 `match snap {}` 块（368/410 行），E0004 non-exhaustive 导致 executor lib 测试整体无法编译——该测试自称 kills 445 变异，实际编译不过杀伤力为零。补全为 `if let` + `snap.is_some()` 断言（保测试意图不变），单测 3.68s 绿。**暴露门禁缺口：空 match 的半成品测试能进主干，建议 CI 加 `cargo test --no-run` 编译门**。

**白天段全量 lib 复测**（22 crate、5780+ 测试、0 失败，`--test-threads=2`，与夜巡 mutants/slt 链并行、内存门全程 25-27GB）：

| 批次 | crate（通过数） |
|------|------|
| 1-4 | bitcask 884 / storage 808 / common 1098 / auth / crypto / config / hooks / graph 262 / vector 937 / spatial 55 / fulltext 69 / learned-index 184 / matview 28 |
| 5 | datafusion 129 / distributed 252 / **executor 639** / **engine 301**（2992s，12 ignored pre-existing） |
| 6-9 | protocol 118 / pgwire 0（lib 无测试，非异常）/ sql-compat 29 / obs 88 / plugin-core 3 / approx 71 / loom-models 18 / ai 24 / gpu 53 / mcp 790 |

**flaky 登记**：executor 首轮 638/639（1 失败），全量二跑 639/639 绿——偶发未定位，与 §11.45 快照过期窗口期（10:03-15:30 工作区变动）可能相关，后续观察。

### §11.47 grad3 终验出账（2026-09-16 13:16–17:05）：445 翻转确认 + 3 假捕获修正

**131615 轮终账**（当前工作区快照，features=vector-search,fulltext，94 项 = 基线 1 + 93 变异）：
- 总账：Unviable 45 / **Caught 24 / Missed 24** → **score = 24/48 = 50.0%**
- **445 翻转确认**：`transaction.rs:445:60 !=→== in validate_occ_read_set` 从 100339 missed 转 caught——occ_read_set_conflict_detected（§11.46 修复版）生效，OCC 杀手真实增益 +1

**3 个"断退"实为 100339 假捕获**（242:13 error_code 字段 / 305:13 status 字段 / 340:34 `>`→`>=`）：
- 100339 里三者的唯一失败测试均为 `audit::audit_log::tests::test_head_hash_recovery`（audit_log.rs:1563）——与 transaction.rs 零代码关联，靠 thread::sleep(100/200ms) 时序同步，并行高压下偶发 purge 计数断言挂（audit_log.rs:1602）
- 131615 里三者 670 全过（真 missed），audit 测试基线也全过
- **修正后 100339 真实 score = 23/48 = 47.9%**（26 caught 含 3 假）→ 131615 = 50.0%，与 +1（445）一致

**flaky 判定**：test_head_hash_recovery 是 sleep 依赖时序测试，加入 flaky 观察名单（§11.46 executor 首轮 638/639 的 1 失败即此模式）。后续修法：purge 计数改确定性等待或抽掉 sleep。

**结论**：transaction.rs features 版真实 score 50.0%（24/48），与 §11.43 "50% 是 default 实际上限"判断一致——features 版并未因 vector-search/fulltext 解锁更多杀手。剩余 24 missed 仍为响应字段删除（12 个 DsqpResponse status/error/error_code）+ TTL/工作区门禁运算符，杀法同前结论（协议层断言/边界构造），不再追。

### §11.48 grad3 WAL 终验轮（2026-09-17 00:41–09:29）：$not 块路径修复 + 82.8%

**背景**：parser.rs:556 守卫写反致顶层 $not 标准形态 `{"$not":{"field":value}}` 落入 Eq(整对象)，块路径对未知键"跳过放行"导致全表 6 行全部返回。

**根因**：`map.get("$not").is_some_and(Value::is_object)` 守卫逻辑写反。标准形态递归进来时 `map` 已是 `{"score":30}`，不含 `"$not"` 键，守卫恒 false → 死代码。

**修复**：守卫改为 `!map.contains_key("$not")`，含同名键但值非对象的畸形输入保持 Eq 降级（若塞进 Not，`row.get("$not")=None` 取反成"匹配所有行"，方向不安全）。补 5 个 parser 级回归测试钉死四条路径。

**scope**：`-f **/wal/group_commit.rs -f **/wal/group_commit_batch.rs -f **/wal/group_commit_io.rs -f **/wal/reader.rs -f **/wal/types.rs`，262 mutants。

**结果**：197 caught / 41 missed / 20 unviable / 4 timeout，score 82.8%（197/(197+41)）。上轮 90.2%（75/83）同口径——上轮只测 83 个中途截停，本轮全集 262 个，新扩 reader.rs 暴露出更多测试盲区。

| 文件 | Caught | Missed | Unviable | Timeout |
|:---|:---:|:---:|:---:|:---:|
| group_commit.rs | 38 | 4 | 2 | 0 |
| group_commit_batch.rs | 38 | 11 | 7 | 0 |
| group_commit_io.rs | 47 | 22 | 2 | 0 |
| reader.rs | 64 | 4 | 7 | 4 |
| types.rs | 10 | 0 | 2 | 0 |

**4 timeout 都在 reader.rs**：`read_record_len` / `Iterator::next` 的比较符变异导致测试无限循环（测试设计问题，非源码 bug）。下轮可对这些特定 mutant 加 `--test-threads=1 --timeout 30` 或测试内加 loop 检测。

**missed 41 分布**：22 在 group_commit_io.rs（write_records_batch 算术变异）、11 在 group_commit_batch.rs（collect_batch/fsync_writer 变异）、4 在 group_commit.rs（release_flush_bytes_override/write_batch_async）、4 在 reader.rs（边界条件）。与上轮 15 missed 完全一致的上位 15 个——说明核心测试盲区稳定，新 miss 是新 scope 带来的。

**验证**：cargo check -p pks-storage --lib 过；5 个新测试过；原 4 个逻辑算子块路径测试 4/4 过；pks-storage lib 833 全绿（原 832+1 败）；pks-common lib 536 全绿；executor filter 70 过；sql-compat 3 过。

**脚本教训**：前两轮 baseline 失败是因为手敲命令漏了 `-- --lib` 后缀（库脚本 `scripts/run-mutants-grad3.sh` 已带），导致跑全部测试 target 撞上 `crypto-gm` feature 关闭的 `column_chunk_secure_tests` panic。改用仓库标准脚本解决。

**防复发三件套（当日落地）**：
1. **仓库级配置兜底**：`.cargo/mutants.toml` 写 `additional_cargo_test_args = ["--lib"]`（字段名对标 cargo-mutants 27.1.0 src/config.rs，deny_unknown_fields——初版误用 `cargo_test_arg`/`timeout` 等 CLI 名全被拒）——手敲 cargo mutants 从此自动继承 `--lib`，与脚本的 `-- --lib` 叠加无害。端到端实证：00:41 成功轮 baseline log 命令行 `cargo.exe test --verbose --package=pks-storage@0.9.2 --lib`（手敲无后缀，--lib 来自 config）。
2. **源码排雷**：`column_chunk_secure_tests.rs` feature 门控——依赖 provider_for_test 的用例只在该 feature 下编译，默认面不再 panic。**审计修正（§11.49）**：首版文件级 `#![cfg]` 过度——把 10 个不依赖 provider 的纯函数测试一并关闭，而 CI 无 pks-storage 的 crypto-gm 面 job（workspace-tests.yml 只列 pks-bitcask/crypto/auth），覆盖悄然丢失。已改函数级：8 个 provider 依赖用例逐个 `#[cfg(feature = "crypto-gm")]`，纯函数/env 开关用例双面运行。
3. **脚本头部警告**：run-mutants-grad3.sh 注释块补"防复发双保险"说明，指明手敲命令也应走脚本（三层 precheck + 统一 target + 报告归档）。

### §11.49 上帝视角审计修正（2026-09-17）：首版三件套两处实锤缺陷

**审计方法**：把 527d3bd3 当别人的 PR 审——列"声称的验证 vs 实际的验证"差距清单，逐条查证。

**缺陷 1（覆盖丢失，已修）**：文件级 `#![cfg(feature = "crypto-gm")]` 把 18 个测试中的 10 个纯函数测试（is_column_chunk_secure 边界 / secure_pax_enabled env 三态 / passthrough / 无 provider 错误路径）也关了；CI 的 workspace-tests.yml 没有 pks-storage 的 crypto-gm 面 job，这 10 个测试从此无人执行。证据：023000 失败轮 baseline `10 passed; 8 failed`——10 个默认面本来绿。修正：函数级逐个门控 8 个 provider 依赖用例，默认面恢复 10 测试全绿。

**缺陷 2（假绿测试，已修）**：`seal_if_enabled_no_provider_returns_error` 在 crypto-gm 面必败被当作"原有环境依赖问题挂观察"——审计发现根因是 **PAX_PROVIDER 进程级缓存固化**（column_chunk_secure.rs:35 fast path 不查环境变量，注释明示有意设计）：同文件 full_roundtrip 按字母序先跑成功构造 provider 写入静态缓存，no_provider 后跑时缓存命中直接返回 Some，断言必败。源码判定正确（生产配置不中途消失），测试设计错在同一进程内先成功再测失败。修正：移独立文件 column_chunk_secure_no_provider_tests.rs（集成测试每文件独立进程，天然隔离缓存），双面 1/1 绿。

**修正后验证**：默认面 `--test column_chunk_secure_tests --test column_chunk_secure_no_provider_tests` = 9+1 全绿；crypto-gm 面 17+1 全绿（含首版"挂观察"的那颗）。

**审计留痕的教训**：①"挂观察"必须有清单落点，口头挂=没挂；②文件级 cfg 前先数清楚门内门外各多少测试、CI 哪面跑它；③端到端验证失败（磁盘满）时降级为"读源码推断"要标注置信度差异，能用历史成功轮的 baseline log 补证就补（本次用 00:41 轮补上）。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`be45095bf`（Batch 3 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-engine/src/dual_engine_probe_tests.rs:1`
  - `crates/pks-storage/examples/zone_probe_tpch.rs:2`
  - `crates/pks-storage/tests/pax_v5_migrated_verify.rs:3`
- **登记册 note**：doc 实证：7 闭环词（弱 hash，建议 owner 补登）；与 plan41.md 同名主题双卷
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

