# dep_map 复跑差异报告（Plan34 S3 里程碑，2026-08-24 晚；#12 批后更新）

口径：`grep -rn "crate::X::" src/Y/ | grep -v "_tests.rs"`（生产面），手工甄别
shim/文档注释/测试伪装者。基线 = S0 初跑（13 环清单），本表为复跑终态。

## 已破环（生产引用归零或仅剩 shim）

| 环 | 破法 | commit | 复跑证据 |
|---|---|---|---|
| #3 storage↔cache | planner 挪 executor（消费方仅 executor/select.rs） | 0c798677 | storage→cache 剩 1 = cov_r9_cache.rs 测试伪装者 |
| #4 storage↔plugin | TypedColumn 族下沉 pks-common → IndexPlugin trait 入 pks-plugin-core | 2ad30873 + 31d29ff3 | storage→plugin 剩 handle.rs 经 shim 引 plugin-core trait（crate 化后为合法 L2→L0） |
| #8 engine↔executor | entity_persist 挪 executor（零 engine 依赖实证） | 4e4e2ab7 | executor→engine 生产引用 0 |
| #10 hooks↔distributed | AckLevel 下沉 pks-common | S1 | hooks→distributed 7 处 = 全部类型引用（common 已解） |
| #11 storage↔distributed | tiered_rpc 挪 distributed（消费面窄实证） | e470ecc8 | storage→distributed 剩 2 = shim + 文档注释 |
| #12 storage↔protocol | ①FilterOp/parse_filter/parse_update_operation 下沉 pks_common::protocol_types（17 处生产引用改直引）②audit 三文件整域挪 executor（真身是横切持久化服务非线协议） | a4157778 + a08dfac0 | protocol→storage 生产引用 **0**；storage→protocol 仅剩 2 处 = validate_table_name*（全在同事热区 backend_impl.rs:96/127，其落账后改 pks_common::error 直引即收口） |
| #13 engine↔auth | 12 函数签名改 &dyn StorageBackend | c1bc312b | auth→engine 生产引用 0（pks-auth crate 已立） |

## 剩余环（堵同事热区）

| 环 | 边（生产引用数） | 阻塞热区 | 破法预案 |
|---|---|---|---|
| #1 error↔storage | error.rs 脏 | pks-common/src/error.rs 1 脏 | From 重分布（同事 i18n 批收口后） |
| #6 storage↔config | storage→config 5 / config→storage 4 | config/env_override.rs 1 脏 | 类型下沉 + BitcaskParams 反转 |
| #5 engine↔datafusion | engine→datafusion 3 / datafusion→engine 25 | datafusion 13 脏 | TxnSessionRegistry 挪 engine 侧 |
| #9 datafusion↔sql_compat | datafusion→sql_compat 9 / sql_compat→datafusion 2 | datafusion/router.rs 脏 | router trait 反转（贴构造器设计，等落账） |

## #12 破环详情（本日新增，两批）

- **批次A `a4157778`**：filter.rs（686 行）/ update_operations.rs（123 行）git mv
  至 pks_common::protocol_types，原位 re-export shim；8 个干净 storage 生产文件
  import 改直引；pks-common 补 regex 依赖。类型层与 3e9abb58（DSQP 类型族八文件）
  同构，FilterOp 是 storage 过滤求值的核心契约类型。
- **批次B `a08dfac0`**：audit_log/audit_table/audit_log_helpers（1744 行）+
  两测试文件 git mv 至 src/executor/audit/；protocol/mod.rs 留 re-export shim，
  engine/executor/hooks 消费者零改动。protocol 域余下 = 纯线协议
  （validate/system_tables/请求响应族/rate_limiter/idempotency_cache），
  S3-b pks-protocol crate 的实体画像已清洁。
- **测试甄别方法论沉淀**：worktree 基线（干净 HEAD 同过滤集）比对——基线 78 红
  ⊇ 工作区 32 红、新增 0、同事未提交断言修复另治好 46 个基线红；audit 域唯一
  挂起 test_head_hash_recovery 经基线二进制复跑同款挂起实证 pre-existing。
  filter_optimizer 3 红 = BugHunt-R3 宽松数值比较（035344d6）vs 陈旧断言。

## 环境统计

- crate 家族：14 员（本日新增 pks-auth / pks-approx / pks-matview；plugin-core 补 index）
- 13 环已破 **7**（#3/#4/#8/#10/#11/#12/#13），剩 4 环全堵同事热区
- storage→distributed 188 / distributed→storage 反向已破；executor/distributed 本体
  crate 化仍等 S3-b（protocol，已只剩 2 处收尾）+ S3-c（pax_backend）双热区
