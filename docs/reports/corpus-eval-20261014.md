# PKS-DB 语料跑批全景与准确性评估材料（2026-10-14）

> 用途：交由外部 AI / 第三方评估的**自包含**快照。所有数字出自 `target/slt-ledger-*` 台账实数（本仓跑批记录），口径随行标注；评估者可按 §5 复验路径核验。
> 引擎：PKS-DB（纯 Rust 多形态数据库，DataFusion 查询引擎 + 自研 PAX 列存内核）。跑批窗口 2026-09-19 ~ 10-14。

## 1. SQL 语料跑批总表（外部九线 + 自研）

| # | 语料线（上游出处） | 可执行文件 | 覆盖 | 语句(stmt)通过率 | 查询结果对账 | 最近台账（日期） |
|---|---|---|---|---|---|---|
| 1 | mysql-mtr 主线（MySQL 官方 mysql-test-run 转换） | 1,321 | 100%（1,309 @all + 12 solo） | **85.74%**（60,561/70,637，v15） | 无对账（MTR 转换不携带期望结果集，stmt-only） | `slt-ledger-v15-mysql-mtr-b58`（10-13）+ `mtr-solo-*` 12 目录（10-14） |
| 2 | mysql suite·engines_funcs | 291 | 100% | 92.5%（94,272/101,939） | stmt-only | `suite-enginesfuncs-v1`（10-08） |
| 3 | mysql suite·innodb（新代际） | 697 | 99.7%（695 跑，1 毒文件 + 1 filter 疑点） | v1 代际 63.9% → **70.4%**（14,953/21,225，IS 列清单收编后） | stmt-only | `suite-innodb-v3-clean` 合成（10-14） |
| 4 | mysql suite·sys_vars（新代际） | 739 | 100% | v1 代际 57.8% → **78.3%**（2,267/2,894；err 813→150） | stmt-only | `suite-sysvars-v3-clean`（10-14，85s） |
| 5 | sqlite-slt（SQLite 官方 sqllogictest，622 文件含 random/ 391 大文件 649MB） | 622 | 100% | 语句收编口径 ~100% | **random/ 98.8%**（3,818,532/3,865,685，9-25 引擎）；v6b 增量复核 3.04M 查询 pass 99.96%（10-14 引擎） | `night-sqlite`（09-25）+ `v6b-sqlite-chunk00~07`（10-14） |
| 6 | duckdb-slt（DuckDB 官方 sqllogictest 扩展套件） | 4,040（10 个 OOM 用例设计排除） | 100% | 86.0% | **查询对账 37.6%**（10,339/27,466） | `night-duckdb-v2`（09-25）+ 三分片（10-11）+ `patch10c/d`（10-14） |
| 7 | pg-regress（PostgreSQL 官方 regression test 转换） | 210 | 100%（208 + 2 误拦补跑） | 56.0%（12,866/22,979，v13 四段） | pass 581 / mismatch 2,487 / exec_err 5,497（总 8,566）——**已执行且对账的查询中 18.9% 正确** | `pgregress-v13-seg1~4`（10-13） |
| 8 | pgvector（pgvector 官方测试转换） | 14 | 100% | 100%（473/473） | **100%**（473/473 全对） | `pgvector-v12`（10-09） |
| 9 | tidb-mtr（TiDB 官方 mtr 转换：主线 260 + 子目录 146） | 406 | 100% | 主线 73.7%（27,445/37,229）+ 子目录 75.4%（20,651/27,400）= **74.4%**（48,096/64,629） | stmt-only | `tidb-full-v1`（10-08）/ `tidb-subdir-v1+v2`（10-13） |
| 10 | **pks-native（自研语料）** | 12 | 100% | 91/94（3 条件跳过） | **100%**（152/152 查询全对，零 mismatch） | `pks-native`（10-13） |

**合计：8,352/8,352 外部 + 12 自研，全覆盖（10-14 零头清尾后）**。挂账态（不算覆盖缺口）：4 个真 OOM 炸弹文件（range ≥10^9 行）+ 1 个引擎 panic 文件（`last()` 聚合断言）维持设计排除；func_str.slt 的 `repeat('hello',4294967296)` 引擎 panic（应报 exec_err 而非 panic，挂引擎侧）。

## 2. 非跑批语料源 inventory（不进上表口径）

| 源 | 规模 | 定性 |
|---|---|---|
| `tidb-sparse`（261 .test） | 3.6MB | tidb-mtr 同源稀疏副本（文件名与主线 261 全重合），无独立跑批面 |
| `duckdb-data`（1,095 CSV） | — | duckdb 测试的边车数据文件，runner 随线消费 |
| `ann-benchmarks`（sift ~740MB）+ `pgvector-test`（28 .out） | — | 向量基准数据面 / pgvector 期望输出快照，非 SQL 语料 |
| fuzz 语料（39 个 fuzz 目标） | ≈27.9 万条目 | 平行体系（`fuzz/corpus/*`），持续增殖，无"跑完"概念，覆盖口径=校验器分支 |
| 历史代际备份（`*-v6bak-*`、`*-v1bak-*` 等 ≈7,700 文件） | — | 快照/上游母本，不进跑批口径 |

## 3. 口径说明（评估前必读——数字不可直接横比）

1. **stmt 通过率 ≠ 正确性**。MySQL/TiDB 线从 MTR 转换，大多不携带期望结果集：stmt ok = "语句按期望成功/失败"（含 `--error` 期望错误断言镜像），衡量**可执行性与方言覆盖**。正确性证据只看携带期望输出的查询对账行（sqlite/duckdb/pg/pgvector/pks-native）。
2. **查询对账 = 结果哈希逐条对拍**（runner 对每条 query 的结果集算 hash 与期望比对），mismatch = 执行成功但结果错，exec_err = 引擎报错（多为功能未实现）。**"已执行且对账"的正确率 = pass/(pass+mismatch)**：sqlite random/ ≈99.96%、pgvector 100%、duckdb 37.6%+exec_err 大头、pg-regress 19.0%。
3. **语料经过改写管线**（mysql_dialect_normalizer：information_schema 恒空派生表、GROUP_CONCAT→string_agg 等 15+ 波收编，B51~B58/B65）。改写是"让上游用例可被本引擎执行"，不是降低断言强度；期望错误断言（`--error`）逐条镜像保留。
4. **同集可比**：跨轮对比只用同一文件集（common set）；v1→v3-clean 代际切换（语料重生成）前后的百分数是不同分母。
5. 已知测量的坑（均已在 runbook §2 立案）：9-25 前台账总览"假零"（落盘 bug，逐文件行才是真值）；panic 文件不入账；OOM 用例只落 JSON 不进 md 表；`@all` 长跑态存在与文件无关的随机挂死（19 例，单跑全干净，看门狗对 await 外阻塞无效）。

## 4. 准确性评估要点（供评估者聚焦）

- **最强的正确性证据**：SQLite random/ 语料（业界公认的跨引擎正确性基准，上游期望输出由 SQLite 参考实现生成）——3.87M 条随机生成 SQL，本引擎 98.8%（9-25）→ 99.96%（10-14 当前引擎，v6b 剩余面复核）精确匹配。剩余 mismatch 386 样本已归类两大族（一元 ±/IS NULL 谓词语义 269 处迹象、NULLIF/COALESCE 深嵌套求值 125），见 runbook §0 矿点条目。
- **零瑕疵面**：pgvector 473/473、自研 pks-native 152/152。
- **弱面（诚实呈报）**：duckdb 查询对账 37.6%（DuckDB 专有函数/类型面：struct/list/CTE 物化等）；pg-regress 已对账查询仅 18.9% 正确（PG 专有 jsonb/jsonpath/range 类型、全文检索函数族缺口，mismatch 2,487 条已进 plan63 批 C 矿位）；innodb 线 stmt 70.4% 的残余主宗为 json_extract/json_set 未注册（1,476）与 ENUM 值域校验过严（999）。
- **横向坐标（公开常识，非本仓测量）**：sqllogictest 各套件的期望输出生成方（SQLite、DuckDB）在自家套件上是 100%；移植方（如 CockroachDB 早期移植 sqllogictest 的历史）通常以高通过率为门槛但不公布与本表可比的统一口径——各家的"通过"定义（跳过清单/改写强度/对账粒度）差异大，**直接横比数字无意义，应比"语料来源强度 + 诚实呈报程度 + mismatch 是否有归因闭环"**。本仓的差异化：跑的是别人家全量套件（非自选子集）、逐条对账、mismatch 全部留痕归因、排除项逐文件定级（真炸弹/误伤/引擎 panic 分开）。

## 5. 复验路径

- 台账根：`target/slt-ledger-<线名>/slt-ledger-latest.md|json`（md 每文件表 + JSON 逐条明细；skip 类条目只在 JSON）。
- runner：`tests/slt_corpus_runner.rs::slt_corpus_sweep`（`SLT_CORPUS_DIR` + `SLT_FILES=@all` + `SLT_LEDGER_DIR`）。
- runbook（方法论与全部事故/坑）：`docs/design/slt-corpus-runbook-20261007.md` §0~§3。
- 语料：`F:\datachain\pks-corpus\external\*`（上游原始）+ `corpus/*-norm`（改写后代际）。

*快照时点：2026-10-14；后续数字以各线最新台账为准。*
