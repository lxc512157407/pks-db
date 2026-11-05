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

## 五、实现路线取舍 / 待补齐项（2026-11-06 口径修正）

> **口径修正**：旧版本页把「替代存量 MySQL 主库」列进"明确不做的能力边界"，并把它与
> PG L3 / SSI 并列。该表述**已作废**——按 [通用 OLTP 路线决策评估](design/oltp-track-decision-20261002.md)
> §一 结论 1 的复议修正，通用 OLTP 必须补到**能承载业务主数据的水位**，"业务主数据放别的库"
> 是待补齐的能力缺口，不是设计边界。双栈 / 外挂 / 数据同步仅为迁移期过渡形态。

**实现路线上的有意取舍**（不追平，但也不等于传统库能力可以不做）：

- **PG L3 完整平替 / PAX v6 / SSI / 行级 MVCC 版本链**：走 OCC + RR + 2PL 等价覆盖与
  热区 Delta 路线，以约 32 人月的组合路线换取 `通用 OLTP × 强多模态`，而非逐项追平 PG。
  详见 [docs/roadmap.md](roadmap.md) 与决策文档 §四。

**必须补齐（当前缺口，不是边界）**：

- 事务性 DDL、真 ALTER 与类型物理重编码
- 行级并发与隔离级完整性（当前实为 RC + 部分 RR）
- B+tree / 权威持久化索引（`PKS_INDEX_CACHE_DIR` 默认关，全仓 PAX-SSTable/LSM 化）
- 本地 WAL 恢复语义与 manifest / AS OF 三条线的收口
- 复杂分析：CBO、窗口函数/递归 CTE 长尾、存储过程
- pgwire / mywire 线协议边角与 PG catalog 内省面

**判定标准**：用户能否**只部署 PKS-DB 一个库**就承接业务主数据 + 向量/全文混合查询。
在达到该标准前，上表是差距清单，不是对外承诺；达到后，§四 的兼容数字才构成竞争力证据。

## 六、复核方式（本页数字的可验证性）

```bash
# 三态计数复扫（与 §三 表对拍）
grep -rln "实现成熟度: \[Full\]" crates/ --include="*.rs" | wc -l
grep -rln "实现成熟度: \[Partial\]" crates/ --include="*.rs" | wc -l
# 拒绝面明细
py scripts/slt_err_tail_classify.py target/slt-ledger-mtr-baseline-v5/slt-ledger-latest.json
```
