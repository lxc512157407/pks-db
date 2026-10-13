# BATCH-60 登记册（B54→顺延：系统三库读面恒空派生表收编，2026-10-13）

- 编号说明：语料批次内部代号 B54（承接 BATCH-59 §三 下一批候选①），`docs/audit/` 顺延 **BATCH-60**。
- 基线：v10 台账 `target/slt-ledger-v10-mysql-mtr-b53/`（同集 82.94%，err 10,824；`mysql__user` not found 171/173 条、performance_schema 系 258 条）。
- 改动面：仅 `scripts/mysql_mtr_to_slt.py`；语料双层重生成（1,321 文件 / 85,087 语句，条数与 B53 后完全一致——改写为等条数替换）。

## 一、取证

- 系统表引用普查（v10 norm 全库）：**1,304 处引用 / 110 表**；动词分布 select 790（读面主宗）/ truncate 76 / create 63 / rename 50 / drop 47 / alter 35 / insert 6。
- 每表被查列抽取（SELECT 投影 + WHERE + JOIN ON 三位）：top 表 = mysql.user（210 引用/39 文件/10+ 列）、pfs.global_status（93）、mysql.general_log（75）、mysql.foreign_keys（62）、pfs.metadata_locks（55）等，共 76 表有列信息。

## 二、修复（`_SYS_TABLE_COLS` 33 表清单 + `_replace_sys_tables`）

- **读面限定**：`FROM|JOIN (mysql|performance_schema|sys).tbl` → `(SELECT NULL AS col, ...) alias`——写面 DDL（TRUNCATE/ALTER/RENAME/DROP）不含 FROM/JOIN db.tbl 形态，天然不进本路径（恒空派生表不可写，不伪装成功）。
- **别名让位**（探针三坑实证）：① DF 派生表别名只收**一个裸标识符**——`(SELECT..) tbl a` 双标识符 ParserError（`found: a`）；② `as a` 形态同炸（`found: as`）；③ 正则别名前瞻必须排除 WHERE/ON/JOIN/GROUP/ORDER 等关键字（首版把 where 吞成别名，真 WHERE 子句被吃）。修法：语句原别名存在时派生表直接用原别名（列引用已按原别名书写不能丢），AS 前缀剥除，关键字负向断言。
- 空清单表 `unused` 单列兜底（B51 同款防零列派生表）。

## 三、验证

- 单测 9/9（别名让位/关键字排除/AS 剥除/双表 JOIN/unused 兜底/写面不碰）；自测 41/41；端到端探针含 insert-select + 派生表 JOIN 全通。
- 语料核验：norm 层 `FROM|JOIN db.tbl` 残留 **0**。
- 7 代表文件对拍（v10→B54）：transactional_acl_tables +65（err 65→0 全清）、grant3 +21、user_account_password_lock +11（11 err 全清）、xa_default +4、wl14965 +4、wait_timeout +1、mdl_sync +0 —— **+106 ok，零回归**。
- **v11 全量**（台账 `target/slt-ledger-v11-mysql-mtr-b54/`）：同集 1,307 文件 82.96% → **83.91%（+0.95pp，+670 ok，逐文件 Δok 无一为负）**；err 10,824 → 10,132（-692）；指纹族：mysql__user not found 173→3、performance_schema not found 258→13、全类 not found 1,307→1,096。
- 五波累计：v6 76.40% → v8 80.29% → v9 80.77% → v10 82.94% → **v11 83.91%**（同集可比口径）。

## 四、跑批过程发现：挂死规律升级 + 自动接力器

- v11 首跑 230 文件挂死（disabled_storage_engines 区段，CPU 零推进双采实锤；**resume 新进程仅 4 文件后同点复现挂死**——单跑/组合单跑均干净）。此后 innodb_pk_extension_on、merge_innodb、partition_debug_sync_stmt 区段再挂三例，**累计 11 例**（v8×2、v9×1、v10×2、v11×3+2 内部）。
- 新特征：**RESUME 回载态下挂点可复现**（同文件第二次挂）且与组合态相关——指向 runner 的台账回载/文件循环资源泄漏类缺陷，证据已足。
- 本批落了**自动接力器**（python 循环：跑 → 20s 粒度监控台账 + CPU 双采 → 判挂杀 → 挂点后首文件入 skip → SLT_RESUME 重启），v11 尾段两轮自动跑完（1 例挂死自动处理）。**这是 runbook"根修前过渡方案"的雏形**，脚本逻辑记入本册（未入库独立脚本文件，核心 = CPU 双采 + 台账停滞双条件判定，与 runbook 卡死判定一致）。
- v11 临时 skip 增补 4 文件（disabled_storage_engines / innodb_pk_extension_on / merge_innodb / partition_debug_sync_stmt——均为长跑态挂点、单跑干净证据齐），不并入 runbook 常态清单（它们不是稳定毒文件），runbook 保持 10 文件版 + 挂死规律注记。

## 五、v11 剩余 err 结构（10,132 条）

Top：already exists 238（跨文件真依赖）、t1 not found 234+112（前置 CREATE 失败级联）、type_coercion 190、`found: (` 表值构造 186+、Unsupported astnode 133、Inconsistent data length 120、weight_string/aes_encrypt/encode 函数面 225、regex not compile 75。下一批候选：① `found: (` 表值构造归因；② exists/not found 跨文件 fixture（工程量大）；③ 函数未注册面（引擎侧立项）。
