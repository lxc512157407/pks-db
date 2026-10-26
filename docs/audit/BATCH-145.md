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

1. **mywire DML 臂无 DF 回退**（exec.rs exec_dml）：`INSERT VALUES
   (1,(75),80)` 括号表达式 / `"75"` 双引号串，MySQL 接受、pks DSQP 拒
   （translate_dml.rs:560 Err 文案明说 "DataFusion path required" 但不
   回退——pgwire route 有该回退，mywire 缺）。UPDATE WHERE 列隐转同面
   （改写产物 `COALESCE(TRY_CAST(name AS DOUBLE),0)=75` 左值非列引用 →
   翻译 Err 无回退）。修法：exec_dml 捕翻译 Err 回退 `ctx.sql_dataframe`。
2. **XAUTOCLAIM 对拍环境**：WSL Redis 升 7.x 或容器起对照端后，2 条
   FAIL 才有对照意义（现 pks 端比真端新）。

## 五、坑记档

- harness 场景键必须**前置 DEL + 入 clean 清单**：跨轮跑的 key 残留
  （RPUSH 追加/组 BUSYGROUP）造伪 FAIL——首轮 SORT 场景全军覆没的教训；
  **幂等性（连跑两遍同结果）是场景验收门**。
- WSL 真 Redis 是 **6.0.16**（INFO server 实测），非 7/8；对照端版本先
  查再定场景面（XAUTOCLAIM 是 7.0+ 命令）。
- mysql harness 场景须显式库上下文：独立连接形态下 USE 不延续，连接
  参数带库（建库语句除外——带库连接发 CREATE DATABASE 报 Unknown
  database 先于建库执行的死循环）。
