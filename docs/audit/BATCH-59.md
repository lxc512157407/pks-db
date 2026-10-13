# BATCH-59 登记册（B53→顺延：mysql-mtr ParserError 多形态四层清剿，2026-10-13）

- 编号说明：语料批次内部代号 B53（承接 v9 收官回报的"ParserError 多形态归因"建议），`docs/audit/` 顺延 **BATCH-59**。
- 基线：v9 台账 `target/slt-ledger-v9-mysql-mtr-b52/`（同集 80.77%，err 12,917，ParserError 全量 3,536）。
- 触发：v9 收官建议"ParserError 多形态归因（8 指纹合计 >1,200）量最大"。
- 改动面：仅 `scripts/mysql_mtr_to_slt.py`（转换器层）；语料双层重生成（中间层 1,321 文件 / 85,087 语句）。

## 一、归因（v9 指纹 → 根因四层）

| 层 | v9 指纹量 | 根因（实锚） | 修法 |
|----|-----------|--------------|------|
| ① MTR 指令漏剥 | ~620（`found: my` 230 / `query_vertical` 204 / `remove_file` 85 / `found: do` 70 / die/print ~30） | SKIP_LINE 未覆盖 MTR perl 残块与 query 格式指令（validate_password_component.slt `my $dict_file=` / user_if_exists.test:103 `query_vertical SELECT` 实锚） | SKIP_LINE 扩 14 分支（DROP PREPARE/QUERY_VERTICAL/QUERY/REMOVE_FILE 系/DO/DIE/SKIP/perl 变量与 IO/PASSWORD 子句/IDENTIFIED/UNDO TABLESPACE/CHECK OPTION/($query/SOUNDS LIKE/EXCEPT） |
| ② let $var= 多行值体拆残 | ~220（`found: order/a/(`） | `let $query = ((SELECT...) ORDER BY` 的**续行**无 let 前缀漏进语句流（unary_query_term.test:47-50 实锚） | `in_let_value` 吞并状态机：let 值体无分号时续行丢弃到分号 |
| ③ skip 面跨行拆残 | 少量粘连（`from mysql.user select` 形态） | SKIP_LINE 命中行无分号时续行漏进缓冲 | `in_skip_value` 吞并状态机（同款到分号） |
| ④ 孤儿段兜底 | ~150（prepare 拆残/ALTER USER 尾段） | 语句拆分产物首词不是合法 SQL 起始词 | flush 级 `_STMT_HEAD_OK_RE` 白名单（DF sqlparser 语句头 + `(` 括号查询）；首词外整条丢 |

**中途纠错（修订者引入-自纠循环，铁律 11 实践）**：首版把 `WHERE\b` 加进 SKIP_LINE —— 误伤跨行 SELECT 的 WHERE 续行（`SELECT ...\n  WHERE x=1;` 的 WHERE 居行首），user_password_history.test:12-14 三行 SELECT 被拦腰截断与下一条 SELECT 粘连（实测产物实锚）。WHERE 分支删除，孤儿判定统一走 flush 白名单（WHERE 不在白名单=纯残段才丢，合法续行随首词 SELECT 通过）。

## 二、全量对拍（v10 台账 `target/slt-ledger-v10-mysql-mtr-b53/`，三段接力）

- 跑批：首跑 809 文件 outfile 区段挂死（CPU 8s 零推进双采实锤）→ SLT_RESUME 接力 502 → 1248 后 variables 区段再挂死 → 二次接力 63 文件完成。两例挂死候选文件单跑全干净（outfile_fsync_debug 9/10 ok、outfile_loaddata 55/57、packet 20/20、variables.slt 等）= **长跑态随机踩中**（runbook 规律第 4/5 例），非文件毒、不扩 skip 清单。
- **同集对拍（1,310 common 文件）**：v9 59,386/73,481 (80.82%) → v10 58,594/70,650 (**82.94%**，**+2.12pp**)；err 12,917 → 10,824（**-2,093 / -16.2%**）。
- stmts -2,894 / ok -792 的定性：B53 移除的语句绝大多数是 v9 记 err 的坏 SQL（MTR 指令/拆残/粘连）；**-792 ok 是 v9 的"误 ok 虚高"**——粘连语句与拆残段恰好执行成功（mdl_sync -147 ≈ raw 162 个 where 续行拆残的偶发 ok、greedy_optimizer -64、derived -44 同款）。pass 率更真，非回归。抽证：mdl_sync raw 头词 where×162/connection×698/let×161，B53 后 SET 头 178 条完好（SET DEBUG_SYNC 未误吞）。
- **ParserError 全量 3,536 → 1,927（-45.5%）**；子指纹：`found: my` 230→0、`query_vertical` 204→0、`remove_file` 85→0、`found: do` 70→0、`found: where` 145→3。
- 25 个全 skip 化文件（ipv6/mysqltest_escape/ssl_connect 等 MTR 指令密集文件）从语料移除（convert_file 返 None；v9 台账里它们合计仅 3 条语句，损失面可忽略）；转换器"丢弃 222 个全 skip 文件"口径同步。
- 四波累计：v6 76.40% → v8 80.29% → v9 80.77% → **v10 82.94%**（同集可比口径）。
- 自测：`mysql_mtr_to_slt.py --self-test` 41/41（含 25 个全 skip 文件清册在转换器输出行）；`mysql_dialect_normalizer.py --self-test` 14/14。

## 三、v10 剩余 err 结构（10,824 条，Top 指纹）

| 指纹 | 量 | 定性 |
|------|-----|------|
| already exists（跨文件真依赖） | 238 | 需 fixture 展开 |
| t1 not found（insert 侧 / select 侧） | 234+112 | 与 exists 同源（前置 CREATE 失败级联） |
| type_coercion 残余 | 190 | 多形态（arith 21 采样 + Time/Timestamp 比较 + Union/Join 面） |
| `end of statement, found: (` / `identifier, found: (` | 186+? | 表值构造/裸括号形态（下一批 ParserError 面） |
| mysql__user / performance_schema 系统表 not found | 171+69 | 系统表恒空派生表面（与 B51 IS 面同款可修） |
| Unsupported astnode (Pref...) | 133 | DF sqltorel 方言面 |
| Inconsistent data length | 120 | VALUES 行长不一（引擎校验） |
| Physical plan not support logical | 110 | 引擎能力面 |
| Insert-on clause not supported | 92 | INSERT ... ON DUPLICATE KEY（方言，可改写） |
| weight_string 76 / aes_encrypt 72 / encode 非 Binary 77 | 225 | 函数未注册/参数面（引擎侧立项候选） |
| regex did not compile | 75 | MySQL 专有正则语法 |

**下一批候选**（按 ROI）：① 系统表恒空派生表扩展（mysql.user/performance_schema.* → B51 同款派生表，~240 条单一根因）；② `found: (` 表值构造归因（186+）；③ 跨文件 fixture 展开（238+346，工程量大）。

## 四、遗留

- runner 长跑态挂死 v10 再 +2 例（outfile/variables 区段，累计 6 例：402/212/1245/809/1248/+1 早前）——根修（进程级超时/看门狗）优先级升至最高，三段接力人肉补位已成本化。
- stmts 口径差警示：跨批次对比 pass 率必须用**同文件集**（本册 common=1310），全量口径受 skip/移除文件数影响不可直接比。
