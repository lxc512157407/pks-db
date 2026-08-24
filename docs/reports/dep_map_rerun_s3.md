# dep_map 复跑差异报告（Plan34 S3 里程碑，2026-08-24 晚）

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
| #13 engine↔auth | 12 函数签名改 &dyn StorageBackend | c1bc312b | auth→engine 生产引用 0（pks-auth crate 已立） |

## 剩余环（全部堵在同事热区）

| 环 | 边（生产引用数） | 阻塞热区 | 破法预案 |
|---|---|---|---|
| #12 storage↔protocol | storage→protocol 36 / protocol→storage 5 | protocol 5 脏 | 46 处分类下沉/单向化（最大工程量，S3-b 同批） |
| #1 error↔storage | error.rs 脏 | pks-common/src/error.rs 1 脏 | From 重分布（同事 i18n 批收口后） |
| #6 storage↔config | storage→config 5 / config→storage 4 | config/env_override.rs 1 脏 | 类型下沉 + BitcaskParams 反转 |
| #5 engine↔datafusion | engine→datafusion 3 / datafusion→engine 25 | datafusion 13 脏 | TxnSessionRegistry 挪 engine 侧 |
| #9 datafusion↔sql_compat | datafusion→sql_compat 9 / sql_compat→datafusion 2 | datafusion/router.rs 脏 | router trait 反转（贴构造器设计，等落账） |

## 环境统计

- crate 家族：14 员（本日新增 pks-auth / pks-approx / pks-matview；plugin-core 补 index）
- storage→distributed 188 / distributed→storage 反向已破；executor/distributed 本体
  crate 化仍等 S3-b（protocol）+ S3-c（pax_backend）双热区
