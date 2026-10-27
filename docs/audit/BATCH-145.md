# BATCH-145：收敛补齐——RESP 四命令 + 双 harness 扩面（BATCH-140 矩阵续）

> 2026-10-26。交接清单可选方向 2/3 合并批：RESP 面 XCLAIM/XAUTOCLAIM/SORT/
> OBJECT 收敛 + mysql harness 扩面（表操作/JOIN/GROUP BY/隐转列）。
> 编号注记：BATCH-143/144 已被 plan70 登记册/plan71 立项册占用，本批顺延 145。

## 一、RESP 四命令（crates/pks-resp，全复用现有设施零新依赖）

| 命令 | 实现 | 复用 |
|:---|:---|:---|
| XCLAIM | PEL 划权（min-idle 门槛/FORCE/JUSTID/IDLE/TIME/RETRYCOUNT/LASTID） | BATCH-139 sgroup_io PEL 模型 |
| XAUTOCLAIM | 游标扫 PEL 批量划权（COUNT/JUSTID；Redis 7 三元组回形） | 同上 |
| SORT | list/set/zset 三路元素面；数值/ALPHA/DESC/LIMIT/STORE/BY nosort | 结构 load 全套 |
| OBJECT | ENCODING/REFCOUNT/IDLETIME/FREQ（ENCODING 按类型近似映射） | cmd_type 探测路径 |

- TOTAL_COMMANDS 145→149（scan_info.rs）；单测 +8（XCLAIM
  基础/JUSTID/FORCE/空闲门槛、XAUTOCLAIM、SORT 四测、OBJECT）全绿，
  pks-resp lib **253/253**。
- **对拍连修三处**（redis-cli 差分定位）：SORT 非数值报错文案对齐 Redis
  原文（`One or more scores can't be converted into double`）；SORT
  WRONGTYPE 用 Redis 原文（去扩展注记）；OBJECT nokey 回 nil（非报错）+
  REFCOUNT 对齐 INT_MAX 口径。
- **连带修 DEL 双计 bug（BATCH-139 预存）**：`cmd_del_ttl_aware`
  （key_cmds.rs）对每个命中 TAG 键各 +1——建组流键 DEL 回 3、双形态回 2
  （XCLAIM 场景对拍实锤）；Redis 语义是"被删的用户 key 数"（每 key ≤1）。
  改按 key 计（任一形态删成功即 +1）。此修复连带消除 6 个预存 FAIL 场景。
- 诚实边界：SORT BY pattern/GET pattern 不支持（需 keyspace 点查展开，
  报 syntax error 说明）；OBJECT ENCODING 是形态映射非存储真相；IDLETIME
  恒 0（无访问时刻统计，对拍注记）。

## 二、RESP harness 扩面（+10 场景，corpus/resp/diff_redis_harness.sh）

XCLAIM 基础/FORCE/空闲门槛、XAUTOCLAIM 全领/空闲拦、SORT 数值/ALPHA/
STORE/OBJECT 族（check_multi_script 单连接形态；键前置 DEL 防跨轮残留 +
新键入 clean 清单）。终态 **PASS 171 / FAIL 15 / SKIP 6**（扩面前
163/23/6）：本批 10 场景全 PASS + DEL 修复消 6 个旧 FAIL。剩余 15 FAIL
= 预存差异（KEYS/DBSIZE/SCAN/COPY/CONFIG 等）+ XAUTOCLAIM 2 条（**环境
面**：WSL 真 Redis 实测 6.0.16 无 XAUTOCLAIM——7.0+ 命令，pks 实现比对
照端新）。

## 三、mysql harness 扩面（+21 场景：表操作/JOIN/GROUP BY/隐转列）

- **harness 库连接参数化**（diff_mysql_harness.sh）：MySQL 端无默认库
  （`No database selected` 而 pks 单库引擎不报——基础场景对拍该双端一致
  行为保持无库形态）；扩面场景以连接参数带 `harness` 库（check 每次独立
  连接，USE 连接态不延续）；建库语句特判走无库连接。
- 终态 **PASS 31 / FAIL 2 / SKIP 4**（扩面前 10/2/4）：新增场景全 PASS，
  含隐转列真链路（name+0→75/0/42/0、name=75→1、name>70→1 与 MySQL 一致；
  §五列隐转规则在 harness 表数据上的端到端复验）+ JOIN/JOIN LEFT/GROUP
  BY/HAVING/表操作全链；**两遍连跑幂等**（场景自洽验收门）。
- 剩 2 FAIL = 已归属移交项（`10/4` DECIMAL 口径、BATCH-141 长度×2）。

## 四、移交（真差异登记，待接）

1. ~~**mywire DML 臂无 DF 回退**~~ **已收口（2026-10-26 同日第二刀；affected
   行数 2026-10-27 第三刀补齐）**：`exec_dml` 翻译 Err 含 "DataFusion path
   required"/"交 DataFusion 处理" 标记串时回退 `exec_dml_via_df`
   （`ctx.sql_dataframe` 全量 rewrite 链 → provider `insert_into`/dml_impls
   落存储；affected 从 count plan 读出——provider 三 impl 按 DF 契约返回
   单行 UInt64 "count"（pks_provider/mod.rs count_plan），e2e 实测 INSERT
   括号值/UPDATE/DELETE 隐转均回真值 1 row affected，与 MySQL 一致）。
   `INSERT (75)` 括号值/双引号串/UPDATE/DELETE WHERE 列隐转
   四形态 e2e 全通（UPDATE name=75 → score=100 落库；DELETE name=42 →
   命中删除）。**连带修四处深层缺口**（缺一则链路断，逐层定位实录）：
   - `string_cols_for_sql` 表提取扩 `UPDATE tbl` 形态（DML 无 FROM →
     列集恒空 → WHERE 列隐转对 DML 从未生效——静默零行的第一层）；
   - `expr_eval.rs` `row_matches_expr` 尾部 + BinaryExpr 比较臂两处通用
     求值桥（函数操作数谓词 `COALESCE(...)=75`/`UPPER(col)='X'` 复核）；
   - `eval_expr_with_row` 补 `TryCast` 臂（解析失败 = NULL 即 TRY_CAST
     本义；与 Cast 共用 `cast_json_value`，is_try 区分 None/Null）+
     `Case`/`IsNotNull`/`IsNull`/`Not` 臂（coalesce 的 simplify 产物是
     CASE，其 when 是 IsNotNull——三层缺口链式暴露）；
   - ScalarFunction 臂先走 UDF `simplify` 再 invoke（coalesce 的
     invoke_with_args 恒 internal_err "should have been simplified to
     case"——DF 设计为 optimizer 期改写，行级求值直 invoke 必炸）。
   单测锚：`coalesce_try_cast_predicate_matches`（'75'→匹配/'abc'→不匹配
   双断言）+ 分层 debug 测；pks-datafusion 443/443、pks-mywire 65/65。
   残余已知差异：`WHERE name=75` 在 MySQL 严格模式（STRICT_TRANS_TABLES）
   报 Truncated incorrect DOUBLE 不落库，pks 按非严格语义落库——sql_mode
   会话面支持另批（harness 场景保留覆盖，FAIL 即分类账素材）。
2. ~~**XAUTOCLAIM 对拍环境**~~ **已收口（2026-10-27，Redis 8 对照批）**：
   发现 WSL `/usr/local/bin/redis-server` 是**自编译 v8.10.2**（apt 6.0.16
   只是 service 面板）——停 apt、8.10.2 守 6380 后真对照就位。收获：
   - **XAUTOCLAIM 空拦游标修复**：扫尽（COUNT 未满即停）回 0-0——
     对拍实锚 r8 回 0-0/pks 曾回最后扫描 id；
   - 10 个原"环境不可对照"FAIL 获真对照转绿；harness 补两件：起跑前
     双端 FLUSHALL（XGROUP/KEYS/DBSIZE/SELECT 族场景非幂等——残留态
     伪 FAIL）+ XPENDING 区间明细 idle 毫秒列归一（paste 拼 4 列抹第 3
     列——跨进程时差，与 TTL 容忍同族）；
   - ~~终态 184/1/7~~（同日第四刀全绿：**OBJECT ENCODING 按 Redis 8
     实测矩阵重写**——embstr 44 字符阈 / hash≤512 ziplist / zset≤128
     ziplist（>skiplist，旧映射此处 hashtable 是错的——Redis zset 编码
     只有 ziplist/skiplist 两态）/ list **listpack**（8.x 短 list 实测，
     旧映射 quicklist 系非默认配置实例误导）/ set intset≤512 /
     REFCOUNT=1（INT_MAX 只属共享整数对象）。单测锚同步三处；
   - **终态 184/185 / FAIL=0 / SKIP 7-8 三遍验证**——RESP harness 全绿
     达成（SKIP 摆动是 XPENDING idle 归一在 SKIP/PASS 边界的临界分类，
     语义同）；harness 对照端口参数化 `REDIS_PORT=6381`（6380 留 apt
     6.0.16，6381 守自编译 8.10.2 完整命令面）；
   - 坑记档补：**对照端要用 `/usr/local/bin/redis-server`（8.10.2）且
     需干净实例**——同机双版本（service 面板指 apt 旧版），且同一
     binary 的不同实例曾现 list 编码漂移（残留 RDB/启动参差异），
     对照一律用新起干净实例（6381）。

## 五、坑记档

- harness 场景键必须**前置 DEL + 入 clean 清单**：跨轮跑的 key 残留
  （RPUSH 追加/组 BUSYGROUP）造伪 FAIL——首轮 SORT 场景全军覆没的教训；
  **幂等性（连跑两遍同结果）是场景验收门**。
- WSL 真 Redis 是 **6.0.16**（INFO server 实测），非 7/8；对照端版本先
  查再定场景面（XAUTOCLAIM 是 7.0+ 命令）。
- mysql harness 场景须显式库上下文：独立连接形态下 USE 不延续，连接
  参数带库（建库语句除外——带库连接发 CREATE DATABASE 报 Unknown
  database 先于建库执行的死循环）。
