# dep_map 复跑差异报告（Plan34 S3/S5 里程碑终版，2026-08-24 深夜）

口径：`grep -rn "crate::X::" src/Y/ | grep -v "_tests.rs"`（生产面），手工甄别
shim/文档注释/测试伪装者。基线 = S0 初跑（13 环清单）。

## 终态：13 环全部已破（2026-08-24 深夜终验）

| 环 | 破法 | commit | 终验证据 |
|---|---|---|---|
| #1 error↔storage | error.rs 下沉 pks-common（独立 crate 结构性零反向）+ BitcaskEngine 改 Box<dyn Error> 变体 + From impl 落 storage 侧（engine/error.rs:51 注释自证） | S1 | pks-common/error.rs 零 crate::storage 引用 |
| #2 crypto↔storage | gpu 阈值探测下放 | S2 | crypto→storage 生产引用 0 |
| #3 storage↔cache | planner 挪 executor | 0c798677 | storage→cache/execution 生产引用 0 |
| #4 storage↔plugin | TypedColumn 下沉 + IndexPlugin 入 plugin-core | 2ad30873+31d29ff3 | handle.rs 经 shim 引 plugin-core trait |
| #5 engine↔datafusion | Any 槽位擦除（OnceLock<Arc<dyn Any>>，registry_for 惰性构建） | 24426a43 | engine→datafusion 生产引用 0（反向 25 处 PksDb = L5→L4 合法） |
| #6 storage↔config | ObjectStoreConfig 下沉 pks_common::storage_config + 别名/io_util/EmbedGlobalConfig 改直引 | 23f9d2dc | 双向生产引用 0/0 |
| #7 storage↔entity | entity 下沉 pks-common（src/entity 已删，lib.rs re-export） | S1 | entity→storage 0；storage 侧 55 处实为 →common 合法 |
| #8 engine↔executor | entity_persist 挪 executor | 4e4e2ab7 | executor→engine 生产引用 0 |
| #9 datafusion↔sql_compat | /api/sql handler 归位 mcp 域（挪胶水替代 trait 反转） | 44a5de4e | sql_compat→datafusion 0（反向 9 处纯函数 = L5 同层单向合法） |
| #10 hooks↔distributed | AckLevel 下沉 pks-common | S1 | 类型引用已解 |
| #11 storage↔distributed | tiered_rpc 挪 distributed | e470ecc8 | storage→distributed 生产引用 0 |
| #12 storage↔protocol | ①FilterOp/parse_filter/parse_update_operation 下沉 ②audit 域挪 executor | a4157778+a08dfac0 | protocol→storage 0（反向剩 2 处 validate_table_name* = 单向合法边，S3-b 时随 pks-protocol 化） |
| #13 engine↔auth | 12 函数签名改 storage 抽象 | c1bc312b | auth→engine 生产引用 0 |

## 本日破环四波（含方法论沉淀）

- **#12 两批**（a4157778/a08dfac0）：36 处记账实查 13 处是测试伪装者；audit 域
  真身是横切持久化服务非线协议。worktree 基线比对法首用（见 plan34 落账）。
- **#6**（23f9d2dc）：记账 5+4 处实查双向各 2~4；BitcaskParams 别名是 S1 下沉
  的漏网尾巴。2 红（save 期望'不存在目录报错' vs 🟠-6 create_dir_all 幂等建
  目录）经基线二进制复跑实证 pre-existing。
- **#5**（24426a43）：plan34 预案"挪 engine 侧"实查不可行（深依赖
  PksSessionContext），改 Any 槽位擦除——L4 ↛ L5 的标准缝，与 distributed
  字段 feature 门控同构。顺手补 handle_sql_post 导出（测试自诞生即 E0432）。
- **#9**（44a5de4e）：预案"router trait 反转"实查无必要——反向 5 处全在
  handler.rs 一个文件，挪胶水归位 mcp 即断，零 trait 设计成本。

## 剩余非环依赖（S3-b/S3-c/S5 crate 化时随行处理）

- ~~storage→protocol 2 处（backend_impl.rs:96/127 validate_table_name*）~~：
  S3-b 已收口改 pks_protocol 直引
- datafusion→engine ~25 处 PksDb / datafusion→sql_compat 9 处纯函数：
  蓝图 L5→L4/L5 同层单向，保留
- executor→storage 194 / executor→protocol 82：pks-executor crate 化的
  引用面（S3-b/S3-c 后随行改路径）

## 环境统计

- crate 家族：15 员（本日新增 pks-auth/pks-approx/pks-matview/pks-protocol；
  plugin-core 补 index）
- **13 环全破**；DoD ⑤ S3+S5 双里程碑生产环计数达成
- S3-b pks-protocol crate 已立（validate/rate_limiter/idempotency_cache/
  system_tables 四实件 + 3 测试迁入；storage 2 处 validate_table_name* 已改
  pks_protocol 直引收口）
- 下一跑道：S3-c pks-storage（画像已出：docs/reports/s3c_storage_profile.md，
  33K 本体 + pks-bitcask 前置批 26.5K + 24 死文件清理，六批方案）→
  executor/distributed 本体 crate 化（194+82 引用面）

- S3-c 批1+批2 已落：binary_codec → pks_common（d9c2e189）、backend_utils →
  pks_common（0458df7e）、pks-bitcask 立 crate（119 文件，本 commit）——
  workspace 现第 16 员，root storage/mod.rs 12 组 pub use 转发兜底
- 下一跑道不变：S3-c 批3-5 pks-storage 本体（33K，子树矩阵
  pks_backend(7)>columnar_store(5)>bitcask(4,已毕)>binary_codec(5,已毕)）
