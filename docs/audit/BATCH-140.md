# BATCH-140：MySQL 方向差分对拍设施 + 首轮方言差异分类账（plan70 矩阵补全）

> 2026-10-25。三生态兼容性盘点结论："Redis 最好（有字节级对拍）/
> PG 第二（有断言语料但存量 32.9%）/ MySQL 第三（协议桥成型但零结果级验证）"
> → 把 Redis 的验证门模式平移到 MySQL：第三生态首次拿到结果级对拍设施。

## 一、设施（corpus/my/diff_mysql_harness.sh，复用 plan43 A.14 形态）

- 双端：WSL 真 MySQL 8.0.46（默认 socket）↔ 宿主 pks-mywire 0.0.0.0:7306
  （`PKS_SERVER_API_KEY` 认证；MYSQL_PWD 环境变量消 -p 警告污染——首轮
  全 FAIL 的教训：warning 文本混进对拍输出）。
- 分类同 redis harness：PASS / FAIL（真方言差异）/ SKIP_MISSING（命令面
  缺口）/ SKIP_NOT_COMP（元数据形态项，META: 前缀场景——pks 报自己的
  真实身份（`8.0.36-PKS`/库清单），目标是**形态同构**而非冒充发行版）。
- 起服务：`cargo build -p pks-mywire` → bin `pks-mywire.exe`
  （`PKS_SERVER_API_KEY=... pks-mywire 0.0.0.0:7306`）。

## 二、首轮差异分类账（16 场景：6 PASS / 6 FAIL / 1 SKIP_MISSING / 3 META）

### A. 真方言缺口（7，按修复成本排序）

| # | 缺口 | 实证（mysql vs pks） | 修复面 |
|:-:|:---|:---|:---|
| 1 | **MONTH() 单函数缺失** | `MONTH('2026-05-06')` → 5 vs `Invalid function 'month'`（YEAR/DAY 都有） | family_entries.rs 注册（EXTRACT 的 MONTH 语义已实现可复用，见 plan62_fn_batch.rs:625） |
| 2 | **LENGTH() 字节语义错** | `LENGTH('中文')` → 6 vs 2（pks 按字符数；MySQL LENGTH=字节，CHAR_LENGTH=字符——pks 的 CHAR_LENGTH 反而对） | 函数层 LENGTH 改字节口径（Utf8 → bytes） |
| 3 | **相邻字符串字面量拼接** | `'x' 'y'` → `xy` vs `x`（pks 只取首字面量，静默丢弃第二个） | sqlparser 层或 rewrite（风险：改变现有合法语义，需评估） |
| 4 | **字符串隐式数值转换** | `'5'+5` → 10 vs `Cannot coerce Utf8 + Int64`（'5'='5.0'='abc'=0 同族） | 方言层 cast 规则（影响面大，MySQL 最深的方言点） |
| 5 | **DIV 运算符不解析** | `10 DIV 3` → 3 vs ParserError | sqlparser 方言 token 或 rewrite 成 `//` |
| 6 | **比较链** | `1<2<3` → 1 vs `Boolean < Int64` 推断失败 | rewrite 拆链（`1<2<3` ≠ SQL 语义，MySQL 把 true 当 1 续比） |
| 7 | **EXTRACT 里 `Invalid function 'read_csv'`** | `EXTRACT(YEAR FROM d)` → 报 read_csv（重写器把 EXTRACT 误改写） | rewrite 层 bug 级差异（不是缺口是错绑） |

## 二A1. 修复实况（同日点状批）

- **#1 MONTH 已修**（month_of 实现 + family_name 分派 + month_udf 注册 + 
  external.rs 会话挂载 + arity 表）；对拍 `MONTH(...)→5/1/NULL` 与 MySQL 一致，
  harness PASS 5→6；单测锚 `month_of_matches_mysql`（真 MySQL 8.0.46 对拍值）。
  过程坑：mywire exe 被运行中进程锁（os error 5 假成功）——改 bin 必须先杀净进程。
- **#7 重分类**：EXTRACT 报 `Invalid function read_csv` 是**改写器把 EXTRACT(YEAR FROM d) 
  整体当表函数改写失败后的级联噪声**——根因是 EXTRACT 表达式不支持，非错绑；
  并归 A#1 同族（日期抽取面注册不全）。YEAR()/DAY() 单函数在、EXTRACT 不在。
- **#2 LENGTH 已修**（mywire 前端方言改写：`dialect_rewrite.rs` 词法安全
  `length(`→`octet_length(`，串/注释/反引号透传+词边界+后随判；pgwire/
  embedded 不经此层，PG length 字符语义不动）；对拍 `LENGTH('中文')=6`
  与 MySQL 一致；单测锚 length_fn_rewritten/non_fn_length_untouched。
  **连带发现引擎级 bug → BATCH-141 移交**：upper/concat 与长度函数同句且
  参数为多字节串时长度值×2（pgwire/mywire 双前端复现，ASCII 串/单发/abs 不触发）
  ——与改写无关的预存在缺陷。
- **移交（非本批）**：jsonb_functions 2 个单测红是 d2f1b2123（plan68 jsonb_set 
  PG 语义修正，10-23）改行为未同步旧断言——同事 plan68 域，本批不动；
  jsonpath_functions 的 `#[cfg(test)]` 缺 feature 门（裸 feature 下 11 编译错）
  亦预存在（plan63 遗留）。

### B. 已达标（6 PASS）

CONCAT/UPPER/LOWER/SUBSTRING/TRIM/REPLACE、NULL 语义族（IS NULL/IFNULL/
COALESCE/ISNULL）、CAST 族、IF/CASE/NULLIF、GREATEST/LEAST/ABS/ROUND/
FLOOR/CEIL/MOD/POW/SQRT、DATEDIFF、DATE_FORMAT、YEAR/DAY。

### C. 形态项（3 SKIP_NOT_COMP + 1 SKIP_MISSING）

- META:VERSION（8.0.46-ubuntu vs **8.0.36-PKS**——如实呈现）、META:@@version_comment、
  META:SHOW DATABASES（default vs 系统库清单）；BOOLEAN 一场景误入
  SKIP_MISSING（分类规则把 CAST 报错误判，语料待修）。

## 二B. 五缺口清偿终态（BATCH-142，同日第二刀）

#5/#6/#3/#7/#4 全部经 mywire 前端 dialect_rewrite 多规则引擎清偿，
harness **PASS 5→10**（首轮 5/7 → 终态 10/2）；细节与移交项见 BATCH-142。

## 三、定位结论（写给后续批次）

1. **协议桥质量意外地好**：21 个函数族首轮即对齐，认证/编码/查询链零
   噪声（warning 污染是 harness 自身问题）。
2. **缺口集中在两处**：①函数注册面散漏（MONTH 缺而 YEAR/DAY 在——
   注册表按批次演进没有 mysql 全集对账）；②**隐式类型转换**是 MySQL
   方言最深处（#3/#4/#6 三条同根：MySQL 把标量比较/算术全走"数值化"），
   是"平替 MySQL"的真正主战场，成本也最高（动 cast 规则影响全 SQL 面）。
3. **建议批次**：#1/#2/#5 一批（点状，半天）；#3/#4/#6 一批（隐转专题，
   先 spike 影响面）；#7 单独查（bug 级）。
4. MTR 存量 err 率 23% 的归因入口 = 本账 §二A 的七个缺口在 MTR 语句中的
   命中率统计（Phase 2 素材）。
5. **Phase 2 已完成（2026-10-25，BATCH-142 §五同日）**：七缺口签名命中
   MTR 存量 err 仅 0.2%（23/11759）——方言缺口的价值面在 harness/实流量，
   不在 MTR 水位；唯一显著族是 §五列隐转同族的 `Utf8 列算术` 102 条
   （embedded 面不经 mywire，收益上界，需 engine 层类型面）。大盘四巨头
   与投入排序见 `docs/reports/mtr-err-attribution-20261025.md`（脚本
   scripts/mtr_err_attribution.py 可复跑再生）。

## 四、运行方式

```bash
# 宿主：cargo build -p pks-mywire && PKS_SERVER_API_KEY=test123 \
#   ./target/debug/pks-mywire.exe 0.0.0.0:7306 &
# WSL：cd /mnt/f/datachain/pks-db && PKS_HOST=<宿主IP> bash corpus/my/diff_mysql_harness.sh
```
