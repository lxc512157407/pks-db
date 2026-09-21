# BATCH-10 审计登记册（Phase 3c 表达式 UPDATE 行级复核 + DF 写路径缓存失效，2026-09-21）

- 基线 commit: 工作区（plan55 Phase 3c 双轨 + 写缓存失效）
- 审核者 / 复核者: ZCode（判别实验 + 锚点测试 + 门禁 sweep）
- 范围声明: VARCHAR/布尔谓词行级复核静默失败 + DF 写路径绕过 DSQP 写后失效导致陈旧缓存

| 编号 | 定级 | file:line | 现象 | 处置状态(修复/排除/暂不动) | commit | SLT 回归锚点(路径或"无,因为…") |
|------|------|-----------|------|--------------------------|--------|-------------------------------|
| 10-🔴-1 | 🔴 | crates/pks-datafusion/src/pks_provider.rs:987-1070（row_matches_expr） | **VARCHAR/布尔谓词行级复核恒 false**：数值轨 `row_value_f64` 对非数值（VARCHAR 列值 + 字符串字面量）返回 None → 跨值域比较恒 false → WHERE grp='b' 命中 0 行 → UPDATE/DELETE 静默 no-op（statement ok 但 storage 不变）。布尔同款 | **修复（2026-09-21）**：row_matches_expr 双轨——数值轨失败时走 JSON 值比较（字符串轨 + 布尔轨）。辅助函数 col_lit_json_pair + row_value_json | 本批 | 单元测试 row_matches_expr_varchar_predicate（pks_provider.rs:1956-1990） |
| 10-🔴-2 | 🔴 | crates/pks-datafusion/src/router.rs:1073（DF 写路径失效）+ crates/pks-executor/src/state.rs:991-1002（bump_generation + invalidate_table_external） | **DF 通道 DML 绕过 DSQP 写后失效**：UPDATE 走 DF fallback 路径时，executor.cache_manager/approx_cache 未清除，generation 未 bump → 写前预热的同文 SELECT 命中陈旧缓存回放旧值（storage 已更新但读出旧数据） | **修复（2026-09-21）**：executor.state 新增 invalidate_table_external（cache_manager + approx + generation 三板斧），router.rs DF 写路径调用替换原 bump_generation | 本批 | 锚点测试 update_expr_multi_row_repro_tests 4/4 全绿 |
| 10-🟡-3 | 🟡 | tests/slt_corpus_runner.rs:213（E0507） | **slt_corpus_runner 编译错误**：resp.error.unwrap_or_else 移动共享引用 | **修复（2026-09-21）**：unwrap_or_else → as_deref().unwrap_or() | 本批 | cargo check --test slt_corpus_runner 0 error |
| 10-🟠-4 | 🟠 | 未定位（现象：pairs_v1.slt line 120/168 行翻倍） | **跨表 SELECT 结果拼接**：表 A 谓词查询后查表 B（谓词查询），B 结果 = A 结果 + B 结果。COUNT(*) 正常（storage 干净，排除双写/双注册）；同表连续查询不触发；不同形态（filters/fields 不同）也触发（排除缓存指纹互串） | **暂不动（2026-09-21 判别实验完成，根因待查——疑 executor/router 跨表响应 buffer 复用残留）**。探针已固化 target/probe-corpus/probe/（6 个 .slt，预构建 exe 可复跑） | - | 本册 §10-🟠-4 最小复现（内嵌语料 + 复跑命令，自包含；target/probe-corpus/ 为临时副本可重建） |

### 验证结果

- **锚点测试**: update_expr_multi_row_repro_tests 4/4 passed
- **pks-native 门禁 r4**: 98.62%（r3 93.79% → r4 98.62%，修复 7 场景）
- **剩余 2 mismatch**: pairs_v1 line 120/168——**判别实验已排除 BATCH-8 归因**（见 10-🟠-4），新登记 executor 跨表查询结果拼接 bug

### 判别实验记录（10-🟠-4 归因更正，2026-09-21）

孤立探针（target/probe-corpus/，slt_corpus_runner 预构建 exe 直跑）：

| 探针 | 内容 | 结果 |
|:---|:---|:---|
| double_repro.slt | 仅 upd_split 建表+2 INSERT+2 目标查询 | **100% 过**（无翻倍） |
| double_repro_full.slt | pairs_v1 前 110 行 + 目标查询 | 100% 过 |
| double_repro_v2.slt | 前置 upd_t 同形查询（grp='b'）+ 目标查询 | **1 mismatch**（复现） |
| count_probe.slt | COUNT(*) 判别 | **COUNT=6 过**（storage 干净）+ 谓词查询翻倍 |
| shape_probe.slt | 前置不同形态查询（grp='a'，只取 id） | **仍翻倍**（排除指纹互串） |
| same_table_probe.slt | 同表两次不同谓词查询 | **不翻倍**（排除"任何连续查询"假说） |

**结论**：触发条件 = 「表 A 谓词查询 → 表 B 谓词查询」，表 B 结果 = A 结果 + B 结果拼接（rowsort 后）。COUNT(*) 正常排除 storage 双写 → **非 BATCH-8 region 双注册**，根因在 executor/router 查询路径的跨表响应拼接（buffer 复用或结果累积未清）。跨表污染且不同形态也触发 → 疑共享响应 buffer 残留。**登记为后续调查项（BATCH-11 候选）**，不阻塞 Phase 3c 交付。

### 10-🟠-4 最小复现（自包含，target/probe-corpus 清空后可从此重建）

`probe/double_repro_v2.slt`（5 语句 + 2 查询即复现）：

```sql
statement ok
CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)

statement ok
INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)

statement ok
CREATE TABLE upd_split (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT, val2 BIGINT)

statement ok
INSERT INTO upd_split VALUES (1, 'a', 10, 10), (2, 'b', 20, 20), (3, 'b', 30, 30), (4, 'a', 20, 20)

statement ok
INSERT INTO upd_split VALUES (5, 'c', NULL, NULL), (6, 'c', 40, 40)

query II rowsort
SELECT id, val FROM upd_t WHERE grp = 'b'
----
2 20
3 30

query II rowsort
SELECT id, val FROM upd_split WHERE grp = 'b'
----
2 20
3 30
```

复跑命令（预构建 exe 直跑，不经 cargo）：

```bash
mkdir -p target/probe-corpus/probe   # 语料按上文写入后：
SLT_CORPUS_DIR=target/probe-corpus SLT_FILES=probe/double_repro_v2.slt \
  SLT_LEDGER_DIR=target/probe-corpus/ledger \
  D:/pks-cache/pks-db/target/debug/deps/slt_corpus_runner-<hash>.exe \
  --test-threads=1 --exact slt_corpus_sweep --nocapture
# 预期：queries 总 2 | pass 1 | mismatch 1（第二查询 got "2 20 | 2 20 | 3 30 | 3 30"）
```

注：探针**有意不放** `corpus/pks-native/`——该目录被门禁 sweep（`SLT_FILES=@all`）扫描，放入会拉低通过率；登记册内嵌即持久锚点，bug 修复后可转正为绿色回归语料。
