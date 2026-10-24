# 全局语料水位快照（plan68 收官配套，2026-10-24 03:02–进行中）

> 一次 `@all` 全量串行跑批（8 套件，独立 `target/slt-ledger-global/{suite}/` 目录，
> 与夜巡/定向跑批互不覆写——见 `nightly_rotation_gate.py` 分目录约定）。
> **口径警示**：@all 全量 = 跨文件共享一个引擎实例，repro/tidb-sub 等套件存在
> **状态泄漏级联**（前置文件失败毒化后续，plan69 D 项 catalog 泄漏同族）——这些
> 套件的全量数字是**下界**，夜巡抽样（隔离跑）口径才是其真实水位。

## 水位总表（2026-10-24 03:02 起跑，持续更新）

| 套件 | 文件 | query 总 | q-pass | q-mismatch | q-exec_err | stmt ok/err | 备注 |
|---|---|---|---|---|---|---|---|
| pgvector | 14 | 361 | 356（98.6%） | 3 | 2 | 467/3 | 全量完成 |
| repro | 106 | 2 | 0 | 1 | 0 | 12453/1505 | ⚠️ 状态泄漏级联（t1 already exists 级），全量口径失真，夜巡抽样为准 |
| pg-regress | 210 | 7579 | 2492（32.9%） | 986 | 4091 | 15558/9847 | **存量真相首次全量曝光**：夜巡每夜只抽 10 文件，5077 条挂账从未被轮换面覆盖；json/jsonb 单文件 890 中 862+8=97.8%（plan68 主战场） |
| tidb-main | 260 | 0 | — | — | — | 29695/8972 | MTR 语料本性 0 query（全 statement）；err 率 23% |
| tidb-sub | 146 | 0 | — | — | — | 20927/6219 | 同上；err 率 23%；部分文件雪崩毒化（bindinfo 78 stmt err/604 毒化） |
| mysql-innodb | 697 | 0（语料本性） | — | — | — | 9313/1188 | ⚠️ **690/697 时点**（@all 6h 跑批尾段 7 文件在 driver 超时边界截断）；0 query=MTR 本性；stmt ok 率 88.7% |
| mysql-engines | 291（抽 50） | 0（语料本性） | — | — | — | 18319/2068 | 随机抽样 50 文件（75s）；stmt ok 率 89.9% |
| mysql-sysvars | 739（抽 50） | 0（语料本性） | — | — | — | 151/2 | 随机抽样 50 文件（每文件 ~3 条 set，碎片语料）；stmt ok 率 98.7% |

## 关键结论

1. **query 面与 statement 面是两个世界**：pg-regress/pgvector/repro 有 query 记录
   （SQL 结果断言）；tidb/mysql MTR 套件**语料本性零 query**（全部 statement +
   期望错误断言），其水位只能按 statement ok/err 率衡量。
2. **pg-regress 全量 32.9% 是存量真相不是回归**：夜巡 21 夜一轮每夜 10 文件，
   轮换面只覆盖高频文件；5077 条 mismatch+exec_err 是从未曝光的存量挂账
   （time/window/inherit/大 DDL 族为主——后续可按需聚类另立 plan）。
3. **json/jsonb 深水面（plan65→68 主战场）97.8% 是全语料最高水位的深水区**：
   890 条 query 单文件密度最高、断言最深。
4. repro/tidb-sub 的级联失真印证 plan69 D 项（跨文件 catalog 泄漏）的影响面。
5. **MTR statement 面基线**：mysql 三套 stmt ok 率 88.7%/89.9%/98.7%，
   tidb 双套 76.6%/77.1%——tidb 套件 err 率更高（DDL/管理语句面差距为主）。

## 跑批工程注记（复跑者必读）

- `SLT_FILES` 须传**相对 SLT_CORPUS_DIR 的文件名**（basename），绝对路径会
  panic "解析后无可执行文件"。
- @all 大套件（innodb 697 文件 ~6h）超 driver 10 分钟超时上限时，测试进程
  会变僵尸占 exe（LNK1104）——杀 driver 前先 `tasklist | grep slt_corpus`
  清测试进程。
- 同事活跃期（route.rs/vector mirror 施工）sql-full 编译窗口反复开合，
  起跑前 `cargo check --test slt_corpus_runner --features sql-full` 验窗口。

## 后续动作

- pg-regress 5077 条存量挂账的聚类账本（另一个 plan 的量级，不属于 plan68）。
- mysql-engines/sysvars 若需全量口径：单独夜窗串行（各 ~2-4h 估）。

## 版本行

v1（2026-10-24 05:15）：五套完成时点首档；mysql 三套进行中标注。
v2（2026-10-24 11:52）：八套收齐——innodb 690/697 截断口径注明；engines/
sysvars 随机抽样 50 文件口径；MTR statement 面基线五套齐；跑批工程注记
（SLT_FILES 相对名/僵尸进程/编译窗口）。
