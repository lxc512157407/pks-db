# PKS-DB 实现成熟度与兼容性矩阵（诚实资产页）

> 生成口径：2026-10-12，源码 `实现成熟度: [Full]/[Partial]` 文件级标记 grep 实测
>（62 Full + 126 Partial + 1 Phase 标记，188 个文件；数字随源码演进漂移，以
> `grep -rn "实现成熟度" crates/ --include="*.rs"` 重扫为准——本页是快照不是承诺）。
> 底稿：[docs/IMPLEMENTATION_ADEQUACY.md](IMPLEMENTATION_ADEQUACY.md)（简化实现
> 充分性论证）；拒绝面明细：[docs/design/sql-compat-longtail-registry-20261008.md](design/sql-compat-longtail-registry-20261008.md)。

## 一、这是什么 / 不是什么

- **是**：把"哪些能力完整、哪些简化、哪些明确不做"摊开给用户看的诚实页——
  每个标记过的源文件声明了自己的实现深度，本页按 crate 聚合。
- **不是**：功能清单（那是 [docs/feature-inventory/](feature-inventory/)），
  也不是通过率报告（那是 SLT 台账，见 §四）。

## 二、标记三态语义（源码 `//! 实现成熟度:` 行）

| 标记 | 语义 |
|:---|:---|
| `[Full]` | 生产语义完整：错误路径/边界/并发面有测试锚定 |
| `[Partial]` | **简化实现，明确够用**：核心路径正确，长尾面（方言变体/极端规模/罕见组合）按 docs/IMPLEMENTATION_ADEQUACY.md 论证收敛 |
| （无标记） | 未自评——多为基础模块（类型/工具层）或测试文件，不进统计 |

`[Stub]`（占位假实现）**全仓为 0**——不存在"看着像能用实际是空壳"的模块；
`[Partial]` ≠ 残废，是"简化 vs 完整"的自觉声明（区别见底稿 §简化vs完整的区别）。

## 三、按 crate 分布（2026-10-12 快照）

| crate | Full 文件 | Partial 文件 | 标记合计 | 说明 |
|:---|---:|---:|---:|:---|
| pks-vector | 24 | 73 | 97 | HNSW/DiskANN/IVF-PQ 主路径 Full；学习型/实验性索引面 Partial 集中 |
| pks-crypto | 26 | 6 | 32 | SM2/3/4/9 国密主体 Full |
| pks-graph | 0 | 13 | 13 | Cypher 子集 + 遍历算法（Phase 0+4 口径自述） |
| pks-bitcask | 1 | 9 | 10 | 热区行缓冲主体 Partial（容量规划/GC 面简化） |
| pks-storage | 2 | 6 | 8 | PaxBackend 列存主体 |
| pks-learned-index | 0 | 8 | 8 | 学习型索引全线 Partial（实验定位） |
| pks-executor | 4 | 2 | 6 | DSQP 执行器主路径 Full |
| pks-fulltext | 5 | 1 | 6 | BM25/RRF 主体 Full |
| pks-approx | 0 | 6 | 6 | 近似计算（实验定位） |
| pks-matview / pks-spatial | 0 | 1 | 1 | 各 1 件 Partial |
| **合计** | **62** | **126** | **188** | 另 1 件非标 Phase 标记（graph_store） |

未标记但生产承重的 crate（pks-common / pks-hooks / pks-protocol 线 /
pks-mywire / pks-pgwire / pks-resp 等）不在此表——零标记 ≠ 零成熟，只是
未做文件级自评；协议面三 crate 的验收口径在各自 BATCH 台账。

## 四、SQL 兼容面（SLT 口径）

- **标准语料**（sqlite-slt/mysql-mtr/pg-regress 三源）：全量 397 万 queries，
  **(pass+认可)/总 = 99.9599%**（2026-10-12 v7 重跑终版，
  plan60 §9.3.16——演进线 v4 99.874% → 终版 99.9599%，残余 47 条
  三态终审归类，无引擎侧待修项）。
- **长尾诚实拒绝**：5648 条 err 全量归类（registry 20261008）——
  A 可收编 3262（65%）/ B 合理拒绝 1211（24%）/ C 语料摩擦 553（11%）；
  定位性拒绝 ~192-255 处是**设计决定不是缺陷**（EXPLAIN 形态/锁服务/
  正则方言/字符串 PK 等，逐类见登记册 §四）。

## 五、现状与真残余（2026-11-06 按 git 提交 + 代码 grep 重核）

> **⚠️ 本节 2026-11-06 首版的「必须补齐清单」已作废**：那份清单抄自 2026-10-02 决策文档与旧版本页，
> 未核对提交历史，把 10 月已落地的批次又列成了缺口。**本仓现状判定准则**：以
> [传统功能完备性矩阵（代码实证版 v4）](feature-inventory/traditional-feature-matrix.md)（2026-10-21，
> 明写「旧文档与本矩阵冲突处以本矩阵为准」）与 `git log` / 代码 grep 为准；本节每条结论必须带
> commit hash 或符号锚点 + 复核日期，不带锚点的"缺口"不作数。
>
> **口径修正**：旧版本页把「替代存量 MySQL 主库」列进"明确不做的能力边界"——该表述**已作废**。
> 通用 OLTP 必须补到**能承载业务主数据的水位**，"业务主数据放别的库"是待补齐缺口，不是设计边界；
> 双栈 / 外挂 / 数据同步仅为迁移期过渡形态。用户 2026-10-19 已拍板"传统 + 向量原生合一"（见矩阵版本行）。

### 5.1 已落地（git 实证，不要再当缺口排产）

| 能力 | 落地证据（commit / 符号） | 说明 |
|:---|:---|:---|
| 真 ALTER、列类型物理重编码、崩溃安全 | `f9c82077`、`0199deb93`、`05db7dbe8`；`alter_column_type__shell` | 热区排干 + 全块 schema 驱动重建 + failpoint 验证 + schema.json 原子写；SQL 端到端回归在 `alter_col_type_regression.rs` |
| 隔离级可声明 + wait-for 死锁检测 | `ac5ed419`（plan61 P1.1）；`IsolationLevel`、`check_wait_cycle` | SET TRANSACTION ISOLATION LEVEL 落态；READ UNCOMMITTED / SNAPSHOT 诚实拒绝 |
| 权威持久化索引（等价物） | `42db6393`、`c42eef455`（.idxdelta）、`2fa03bc4f`（稳态 2.76~2.88×）；`index_recovery_keys`、`correct_loaded_cache_from_recovery` | **B+tree 是已否决的实现路线**（写放大，见存储形态选型 §四），不是能力缺口；`PKS_INDEX_CACHE_DIR` 默认关是 opt-in 开关，非"未实现" |
| WAL / manifest / AS OF 三线 | `0ae97a965`（plan64 文件级快照 AS OF 全链）、`0e5326f8b`（AS OF 双语法接 SQL 面）、`7d3b23376`、`0a1af2126` | `plan64_snapshot_asof_tests` 覆盖精确代回溯 / 代间热区戳 / 墓碑 / 跨重启 / retention |
| 窗口函数（含 PG EXCLUDE）、递归 CTE、FULL OUTER JOIN、UPSERT、SEQUENCE、视图 | 矩阵 §一 v4 三方实证；`281535e20`（EXCLUDE NO OTHERS） | 功能本体已具备，不是"复杂分析长尾缺席" |
| CHECK / FK 全写路径强制（含 MERGE 旁路） | `3e7ad0d3c`、`e314a9d2d`；矩阵 v2 勘误（v1 定罪为误判） | 子表 `enforce_foreign_keys` + 父表 `referential.rs` 五动作 + 存量行预检 |
| PL/pgSQL 解释器 / CALL 过程链 | `9bc0883af`、`2645797c2`、`647ac82b8` | 存储过程不是空白 |
| pg_catalog / 线协议 / COPY / 用户管理 DDL | `8ee4fe911`、`ec0da0fff`、`604ab430a`、`a95d6ee3a` | 内省面与生态面持续在补 |
| ANALYZE 表级/列级统计 | `analyze_table`（plan64 切片5，引擎侧统计注册表） | 快照语义（写入不自动失效），与 PG 同款需重跑 ANALYZE |

### 5.2 真残余（2026-11-06 复核，均带锚点）

- **隐式事务生命周期 / SAVEPOINT 面**：`377c2a14a` 隐式 BEGIN 净负回退（全量 3019→3006），
  `route_savepoint_stmt` 注释明记「SAVEPOINT 面收益依赖完整隐式事务生命周期，属事务子系统批」。
  SAVEPOINT 功能本体 2026-09-30 已闭环（`txn_savepoint.rs`），残的是生命周期与行可见性。
- **时间 / 时区深水区**：DateStyle 会话变量渲染语义（矩阵 v4 §二）；plan70 / plan71 持续清偿
  horology / range / timestamptz 族，数字以当批 ledger 为准，**不按 10 月旧快照复述**。
- **语料级语义磨平**：pg-regress 严格 tf 口径下的渲染 / cast 长尾（plan70 三分类 ① 类挂账），
  属"功能在、边缘语义差"，不是功能缺席。
- **规模化与生态成熟度**：数千并发、TB 级分析、成熟 HA / 复制 / PITR 生态——是**实测水位差距**，
  需按具体负载对拍，不得按清单断言功能缺失。

### 5.3 实现路线上的有意取舍

PG L3 逐项追平 / PAX v6 / SSI 谓词锁 / 行级 MVCC 版本链 → 走 OCC + RR + 2PL 等价覆盖与热区
Delta 路线，以约 32 人月的组合路线换取 `通用 OLTP × 强多模态`，而非逐项追平 PG。
这是**手段取舍，不等于传统库能力可以不做**，详见 [roadmap.md](roadmap.md) 与决策文档 §四。

**判定标准**：用户能否**只部署 PKS-DB 一个库**就承接业务主数据 + 向量/全文混合查询。
§5.2 是排产输入，不是设计边界；§四 的兼容数字须按同批次 ledger 复核后才构成竞争力证据。

## 六、复核方式（本页数字的可验证性）

```bash
# 三态计数复扫（与 §三 表对拍）
grep -rln "实现成熟度: \[Full\]" crates/ --include="*.rs" | wc -l
grep -rln "实现成熟度: \[Partial\]" crates/ --include="*.rs" | wc -l
# 拒绝面明细
py scripts/slt_err_tail_classify.py target/slt-ledger-mtr-baseline-v5/slt-ledger-latest.json
```
