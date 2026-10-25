# MTR 存量 err 归因 Phase 2——七缺口命中率分类账（2026-10-25）

> 触发：BATCH-140 §三4（"MTR 存量 err 率 23% 的归因入口 = 七缺口命中率
> 统计"）；时机 = BATCH-140/142 七缺口全清后（缺口清完跑最有意义）。
> 数据源：target/slt-ledger-global/{suite}/slt-ledger-latest.json 的 entries
>（2026-10-24 @all 全量跑批，口径警示见 corpus-global-waterline-20261024.md：
> tidb-sub 等存在状态泄漏级联，数字是下界口径的**静态归因**，非复跑）。
> 方法：七缺口错误面签名 × stmt_error entries 的 (sql, detail) 匹配。
> 复现：`cmd /c F:\anaconda\bin\python.cmd scripts\mtr_err_attribution.py`
>（脚本同仓可再生本表；gap4b 为 §五列隐转同族签名，非七缺口原列）。

## mysql-innodb（stmt_error=1098，缺口签名命中=0，占 0%）

- 全部七缺口签名零命中（err 大盘与方言缺口无关，见指纹表）


## mysql-engines（stmt_error=2592，缺口签名命中=3，占 0%）

- **gap1-month-fn**：3 条，1 文件
  - date_function.slt:529 `select month(c1) from t3;`
  - date_function.slt:553 `select month(c1) from t3;`
  - date_function.slt:577 `select month(c1) from t3;`

## mysql-sysvars（stmt_error=2，缺口签名命中=0，占 0%）

- 全部七缺口签名零命中（err 大盘与方言缺口无关，见指纹表）


## tidb-main（stmt_error=5092，缺口签名命中=62，占 1%）

- **gap5-div-op**：3 条，3 文件
  - admin.slt:402 `select bit_xor(crc32(md5(concat_ws(0x2, "c1", "c2")))), ((cast(crc32(md5(concat_ws(0x2, "c`
  - issues.slt:118 `select null div 0;`
  - physicalplantest_physical_plan.slt:172 `explain format tree select /*+ limit_to_cop() */ a from tn where a div 2 order by a limit `
- **gap6-compare-chain**：5 条，2 文件
  - core_integration.slt:204 `select v1.c0 from v1 where (true)like(v1.c0);`
  - point_get.slt:71 `select t0.c1 from t0 where t0.c1=-129;`
  - point_get.slt:74 `select t0.c1 from t0 where t0.c1=-128;`
  - …等 2 条
- **gap7-extract**：2 条，2 文件
  - expression_issues.slt:245 `select extract(day_microsecond from '-512:37:22.00');`
  - physical_plan.slt:19 `select extract(day_hour from 'ziy') as res from t order by res limit 1;`
- **gap4b-utf8-col-arith**：52 条，10 文件
  - aggregate.slt:780 `select c1 + 0 from t1;`
  - aggregate.slt:783 `select c1 + 0, count(c1) from t1 group by c1 order by c1;`
  - aggregate.slt:787 `select c1 + 0 from t1;`
  - …等 49 条

## tidb-sub（stmt_error=2975，缺口签名命中=60，占 2%）

- **gap5-div-op**：3 条，3 文件
  - executor_admin.slt:402 `select bit_xor(crc32(md5(concat_ws(0x2, "c1", "c2")))), ((cast(crc32(md5(concat_ws(0x2, "c`
  - executor_issues.slt:118 `select null div 0;`
  - planner_core_casetest_physicalplantest_physical_plan.slt:172 `explain format tree select /*+ limit_to_cop() */ a from tn where a div 2 order by a limit `
- **gap6-compare-chain**：5 条，2 文件
  - executor_point_get.slt:71 `select t0.c1 from t0 where t0.c1=-129;`
  - executor_point_get.slt:74 `select t0.c1 from t0 where t0.c1=-128;`
  - executor_point_get.slt:77 `select t0.c1 from t0 where t0.c1=128;`
  - …等 2 条
- **gap7-extract**：2 条，2 文件
  - expression_issues.slt:245 `select extract(day_microsecond from '-512:37:22.00');`
  - planner_core_physical_plan.slt:19 `select extract(day_hour from 'ziy') as res from t order by res limit 1;`
- **gap4b-utf8-col-arith**：50 条，9 文件
  - executor_aggregate.slt:780 `select c1 + 0 from t1;`
  - executor_aggregate.slt:783 `select c1 + 0, count(c1) from t1 group by c1 order by c1;`
  - executor_aggregate.slt:787 `select c1 + 0 from t1;`
  - …等 47 条

## 五套件汇总

| 缺口 | innodb | engines | sysvars | tidb-main | tidb-sub | 合计 |
|---|---|---|---|---|---|---|
| gap4b-utf8-col-arith | 0 | 0 | 0 | 52 | 50 | 102 |

stmt_error 五套件合计 11759 条；七缺口签名合计命中 125 条（1.1%）。

## 剩余大盘聚类（缺口无关的 stmt_error 归因）

| 类别 | innodb | engines | sysvars | tidb-main | tidb-sub | 合计 |
|---|---|---|---|---|---|---|
| P:MTR占位符$var（perllet/let模板变量未展开） | 32 | 39 | 0 | 0 | 0 | 71 |
| P:straight_join | 6 | 50 | 0 | 22 | 17 | 95 |
| P:语法组合（多值/嵌套） | 26 | 34 | 0 | 90 | 26 | 176 |
| P:其他方言语法 | 195 | 573 | 0 | 935 | 480 | 2183 |
| S:元数据列缺失（information_schema/系统表） | 196 | 6 | 2 | 298 | 208 | 710 |
| T:表不存在（级联毒化/前置失败） | 121 | 92 | 0 | 1702 | 944 | 2859 |
| D:PK/UNIQUE 冲突（期望错误断言面） | 235 | 736 | 0 | 101 | 74 | 1146 |
| C:存储过程 CALL 未注册 | 23 | 0 | 0 | 0 | 0 | 23 |
| F:外键约束 | 9 | 0 | 0 | 9 | 7 | 25 |
| O:其他 | 255 | 1059 | 0 | 1873 | 1159 | 4346 |

## 结论

1. **七缺口对 MTR 存量 err 大盘几乎无贡献：0.2%（23/11759，gap4b 除外）**。
   innodb/sysvars 零命中；engines 仅 3 条 month()（已修，复跑即消）；tidb
   双套合计 20 条——其中 gap6 的 10 条实为 `c1=-129` 型负数字面量比较
  （签名过宽的误命中），真命中更低。**方言缺口清偿的价值面在 diff harness
   （16 场景）与 mysqlslap/Connector-J 实流量，不在 MTR 存量水位**——
   MTR 的 err 是另一群问题（见 3）。
2. **gap4b（Utf8 列算术，BATCH-142 §五同族）102 条是唯一显著族**（1.1%
   总占比；tidb-main 52 + tidb-sub 50，如 `select c1 + 0 from t1`）。但
   MTR 走 slt_corpus_runner **embedded 面，不经 mywire 前端改写**——§五
   规则覆盖不到；这 102 条是"列隐转下沉 engine 层"的收益上界（analyzer/
   类型强制面议题，plan71 级），非前端文本层可清。
3. **大盘四巨头（缺口外 err 的主体）**，按可清偿性排序：
   - **T:表不存在级联 2859**（tidb-main 独占 1702）：前置 stmt 失败毒化
     后续（waterline 结论 4 同族）——解法是分批隔离跑批/级联切断，非
     SQL 能力面，成本最低；
   - **D:PK/UNIQUE 冲突 1146 + O:其他里的 NULL 断言面**：engines 的
     `Primary key cannot be NULL` 190+60+20 与 PK 冲突 736——期望错误
     断言语义差（MySQL 对某些 NULL 插入是 warning 非 error），语义对齐
     专题；
   - **P:方言语法 2525**：MTR 专属形态（$var 模板 71 / straight_join 95 /
     多值嵌套 176 / 其余 2183）——修复价值 = 让 MTR 语料可跑，与运行时
     MySQL 平替的兼容面重叠度低，属语料工程面；
   - **S:元数据列缺失 710**：information_schema/performance_schema 覆盖
     广度专题（file_size/total_row_versions/table_name 等）。
4. **O:其他 4346 的深水指纹极散但有几个单点大族**：engines 的
   `cosine_distance 非布尔谓词` **458**（`WHERE cosine_distance(...)<x`
   型谓词面——数值函数结果再比较，DF 谓词推断不支持，一函数族一专题）；
   tidb 的 boolean 公共类型推断 105、naaj 单列限制 50、递归 CTE 1000 上限
   44、TABLESAMPLE 29、标量子查询/外列引用不支持 57——**每族 20-60 条，
   皆为引擎功能面，非方言改写面**。
5. **对后续的排序建议**：MTR 水位提升的正确投入序 = ①隔离跑批消级联
   （2859 条，工程面零 SQL 风险）→ ②cosine_distance 谓词与 NULL 断言
   语义两单点专题（各 ~400/~300 量级）→ ③Utf8 列算术 engine 层类型面
   （上界 102）。三项合计 ≈8-10% err 面，其余为长尾；继续挖方言缺口对
   MTR 水位无增益（结论 1）。

