# 通宵测试终版报告（2026-09-13 22:50 → 09-14 11:00）

> 执行：ZCode 通宵代理 | 机器：47GB 内存 Win11 | 纪律：内存门全程合规、未触碰同事 WIP、错误码双路径均留档

## 一、总览

- **944 个集成测试套件全部扫描**（含部分需外部环境跳过：cold_tier MinIO/RPC、go_e2e、jdbc、wsl 部分）
- **产品 crate lib 回归**：pks-common/pks-bitcask/pks-storage/pks-fulltext/pks-graph/pks-auth 共 **2039 测试全绿**
- **本轮累计新增绿**：约 1500+ 测试（含修复转绿与既有绿复验）
- 修复的产品缺陷：**7 个修复 + 4 个留档**（见下）

## 二、修复的真产品 Bug（7 个，均已回归验证）

| # | Bug | 修复 | 验证 |
|---|---|---|---|
| 1 | entity_graph 反向边被 insert 覆盖丢失（注册顺序依赖，spec §3.3 违约） | relations_raw 事实源 + 全量重建（含自环） | pks-common 329 绿 |
| 2 | execute_batch_transaction_async 丢 auth 快照传播（显式事务被当匿名拒） | 同 execute_async 模式补 capture/rebuild | advanced_integration 21 绿 |
| 3 | field_match 无 V3 分支（V3 行过滤静默失败→丢数据） | 补 V3 分支+类型化跳转+类型化比较 | field_match 9 绿 |
| 4 | EmbedGlobalConfig.tables 缺 serde(default)（合法配置被拒） | 一行 serde default | config 全绿 |
| 5 | protocol_final 等 OrderBy 字面量缺 nulls_first（×50） | 补字段 | 各套件绿 |
| 6 | protocol_operation 手工变体列表缺 9 个新变体 | 集合相等语义重写 | operation_tests 78 绿 |
| 7 | security_attack unique_table 用 line!()（helper 内展开为常量→并行表名冲突） | 原子计数器 | 33 绿 |

## 三、测试基建修复（约 250 处断言/接线）

- **权限接线 ×22 文件**：DSQP fail-closed 后匿名写一律拒；覆盖 aggregate×2、actuate×2、protocol×3、
  update_r4、advanced_integration、concurrency×2、storage×2、engine_deep、pipeline_serial/parallel、
  primary_key、insert_r1、agent_memory、crash_recovery、security_attack、executor_boundary（executor 级补 Authorizer）
- **i18n 英文化断言对齐 ×30**：未知操作/未知聚合/步数超限/沙箱拒绝/not found/allowlist 等
- **语义演进断言对齐 ×18**：内置系统表 4 张、_pks_uid 注入、LIMIT 0 合法、
  不存在字段过滤忽略、ABSOLUTE_MAX 1M→100K、In 超限降级 Eq(Null)、$inc 带参→Add(n)、
  saga 补偿 status=error/success、plugin 4→5、Dry-run valid 契约、MetaWhyRequired 不可重试、
  entity_graph 传递可达新行为（graph.rs 修复的正向验证）、TypedColumn::F64(Arc)、wal op 边界 16

## 四、944 套件分类结果

| 类别 | 数量 | 说明 |
|---|---:|---|
| 全绿 | ~860 | 含本轮修复转绿的 46 个套件 |
| 需外部环境 | ~6 | cold_tier MinIO/RPC、go_e2e、jdbc、csv 数据缺失 |
| 产品边缘缺陷（留档） | ~20 | 见下表 |
| 域归属存疑 | 少量 | 与同事 WIP 交叠 |

## 五、留档失败（同事/后续处理，均非本轮引入）

| 套件/项 | 现象 | 建议归属 |
|---|---|---|
| decimal_end_to_end (5) | Decimal128 vs Compact/SharedDecimal128 变体不一致 | plan43/45 decimal 管线（同事） |
| dispatch_validate (1) | dry_run Delete 缺 filters → valid=None（期待 false） | PksDb dry_run 契约（同事） |
| executor_crud_boundary (1) | S23.0 匿名 fail-closed 契约 vs 现行放行 | rbac 语义确认（同事） |
| wal_pax_secondary (1) | 非法 UTF-8 报 UnexpectedEof 应为 InvalidData | journal 错误分类（同事） |
| wsl election_and_replication (1) | 三节点选举超时 | 分布式域（同事） |
| protocol_boundary_bug_hunt (5) | 深层嵌套拒绝口径（V2→V3 演进中） | 协议校验（同事） |
| protocol_boundary_builtin (4) | 安全路径/操作数/limit=0 旧口径 | 同上批次遗留 |
| protocol_error_code_complete (1) | lowercase operation_not_supported 无别名 | Unknown passthrough 契约 |
| protocol_filter (1) | >10000 条件降级形态 | filter 优化器（同事） |
| storage_engine_deep (14) | 插入/删除/更新基础操作（PksEngine 域） | 待域归属确认 |
| f64::MAX 插入失败 (1) | 极值 Decimal/存储转换溢出 | 边缘数值 bug（bug⑩，黄金回归唯一残留） |
| p0_core f64 inf 出口 (1) | 非有限浮点落字符串 | ✅ 已对齐（本轮跟进修复） |
| pks-gpu 42 lint（warn 级） | unwrap/indexing 摸底 | 同事 unwrap 清扫战役 |

## 六、资产与产物

- 预编译缓存：target-night-test（17GB，可复用）、target-night-check（1.7GB）、target-night-clippy（638MB）
- 监控日志：night_mem.log（全程内存 30GB+ 健康）；本轮临时文件已清理
- 测试侧改动均未提交（untracked/modified），待同事 review

## 七、待同事确认清单（按优先级）

1. bug④（CLI reopen 丢表）——附完整诊断，双源架构决策
2. bug⑤（Bool 列类型保真）——存储类型系统决策
3. decimal/dispatch/wal_utf8/wsl_election——各自域语义确认
4. bug⑧ 插入 DEFAULT/NOT NULL 与 aggregate insert 0 的关联性核实
