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
| pg-regress | 210 | 7579 | 2616（34.5%） | 199 | 3995 | 15558/9847 | **plan70 七刀清偿后**（2026-10-25）：开工 2492→2616（**+124**），mismatch 986→199，exec_err 4091→3995；修复=bool 强转/数组渲染/PKS_TIMEZONE/文件界会话态隔离/COPY 装载链/efd 定态/elements_text null 全链（plan70 v1-v9，详见 docs/plans/plan70-pgregress-triage.md）；真口径须**前台跑批**（Git Bash 后台任务丢 env 前缀——full2 假低分教训）；剩余大头 range/multirange 617（子系统级，plan71 候选）、horology 字面量 25+177、timestamptz 72（五族聚类已入档） |
| tidb-main | 260 | 0 | — | — | — | 29695/8972 | MTR 语料本性 0 query（全 statement）；err 率 23% |
| tidb-sub | 146 | 0 | — | — | — | 20927/6219 | 同上；err 率 23%；部分文件雪崩毒化（bindinfo 78 stmt err/604 毒化） |
| mysql-innodb | 697 | 0（语料本性） | — | — | — | 9313/1188（ok 88.7%） | ⚠️ @all 全量 **跑完 11:48 end**（8h45m），但台账 md 汇总停在 690/697 时点（09:00 曾有一次测试进程级中断续跑，汇总取 early 数据）；0 query=MTR 本性 |
| mysql-engines | 291 | 0（语料本性） | — | — | — | 99078/7052（ok 93.4%） | **@all 全量**（7.5 分钟跑完——文件小） |
| mysql-sysvars | 739 | 0（语料本性） | — | — | — | 2306/111（ok 95.4%） | **@all 分批 370+369**（批间换实例，各 ~50s）——直跑 @all 在 530 文件处累计态崩溃（见注记 6） |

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
5. **MTR statement 面基线**：mysql 三套 stmt ok 率 88.7%/93.4%/95.4%，
   tidb 双套 76.6%/77.1%——tidb 套件 err 率更高（DDL/管理语句面差距为主）。
6. **⚠️ @all 共享实例累计态崩溃（新发现，2026-10-24）**：sysvars 直跑 @all
   在 530/739 文件处 STATUS_STACK_BUFFER_OVERRUN（0xc0000409）崩溃——
   同文件隔离单跑 0.3s 全过，排除毒文件；根因 = 共享引擎实例累计 530 文件
   的 SET 变量/状态到阈值触发 fail-fast。**这是 tidb-sub 雪崩级联（结论 4）
   的硬崩溃变体**：@all 大套件须分批（≤370 文件/批，批间换实例）。

## 跑批工程注记（复跑者必读）

- `SLT_FILES` 须传**相对 SLT_CORPUS_DIR 的文件名**（basename），绝对路径会
  panic "解析后无可执行文件"。
- @all 大套件（innodb 697 文件 ~9h）中途会有一次测试进程级中断续跑——
  **台账 md 汇总可能取 early 数据**（innodb md 停在 690/697 时点，实际跑完），
  复核以 `mysql-innodb-partial/slt-ledger-latest.json` 的 PARTIAL/elapsed 为准。
- driver 脚本无 timeout 保护时，被外层超时杀死后测试进程会变僵尸占 exe
  （LNK1104）——先 `tasklist | grep slt_corpus` 清测试进程再重跑。
- 同事活跃期（route.rs/vector mirror 施工）sql-full 编译窗口反复开合，
  起跑前 `cargo check --test slt_corpus_runner --features sql-full` 验窗口。
- 并发双跑批（driver @all + 手工抽样）会竞态串写同一 ledger 目录——本轮
  sysvars 的 md 被抽样版覆盖即实证，复跑时确保单跑批独占目录。

## 后续动作

- pg-regress 5077 条存量挂账的聚类账本（另一个 plan 的量级，不属于 plan68）。
- 累计态崩溃根因（530 文件 SET 累计触发 0xc0000409）：值得专项定位
  （会话变量表无界增长 or fail-fast 保护误触），复现路径本文注记 6。

## 版本行

v1（2026-10-24 05:15）：五套完成时点首档；mysql 三套进行中标注。
v2（2026-10-24 11:52）：八套收齐——innodb 690/697 截断口径注明；engines/
sysvars 随机抽样 50 文件口径；MTR statement 面基线五套齐；跑批工程注记
（SLT_FILES 相对名/僵尸进程/编译窗口）。
v3（2026-10-24 12:05）：时间线还原修正——driver 其实跑完全部 8 套
（innodb 11:48 end 8h45m、engines @all 全量 99078/7052 ok 93.4%）；并发
抽样竞态串写 sysvars md 的实证与口径定稿。
v4（2026-10-24 12:10）：sysvars @all 补齐——直跑在 530/739 累计态崩溃
（0xc0000409，单跑同文件 0.3s 绿=非毒文件），分批 370+369 全绿
2306/111 ok 95.4%；累计态崩溃为新发现（结论 6），@all 大套件须分批。
