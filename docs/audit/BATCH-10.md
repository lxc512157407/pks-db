# BATCH-10 审计登记册（Phase 3c 表达式 UPDATE 行级复核 + DF 写路径缓存失效，2026-09-21）

- 基线 commit: 工作区（plan55 Phase 3c 双轨 + 写缓存失效）
- 审核者 / 复核者: ZCode（判别实验 + 锚点测试 + 门禁 sweep）
- 范围声明: VARCHAR/布尔谓词行级复核静默失败 + DF 写路径绕过 DSQP 写后失效导致陈旧缓存

| 编号 | 定级 | file:line | 现象 | 处置状态(修复/排除/暂不动) | commit | SLT 回归锚点(路径或"无,因为…") |
|------|------|-----------|------|--------------------------|--------|-------------------------------|
| 10-🔴-1 | 🔴 | crates/pks-datafusion/src/pks_provider.rs:987-1070（row_matches_expr） | **VARCHAR/布尔谓词行级复核恒 false**：数值轨 `row_value_f64` 对非数值（VARCHAR 列值 + 字符串字面量）返回 None → 跨值域比较恒 false → WHERE grp='b' 命中 0 行 → UPDATE/DELETE 静默 no-op（statement ok 但 storage 不变）。布尔同款 | **修复（2026-09-21）**：row_matches_expr 双轨——数值轨失败时走 JSON 值比较（字符串轨 + 布尔轨）。辅助函数 col_lit_json_pair + row_value_json | 本批 | 单元测试 row_matches_expr_varchar_predicate（pks_provider.rs:1956-1990） |
| 10-🔴-2 | 🔴 | crates/pks-datafusion/src/router.rs:1073（DF 写路径失效）+ crates/pks-executor/src/state.rs:991-1002（bump_generation + invalidate_table_external） | **DF 通道 DML 绕过 DSQP 写后失效**：UPDATE 走 DF fallback 路径时，executor.cache_manager/approx_cache 未清除，generation 未 bump → 写前预热的同文 SELECT 命中陈旧缓存回放旧值（storage 已更新但读出旧数据） | **修复（2026-09-21）**：executor.state 新增 invalidate_table_external（cache_manager + approx + generation 三板斧），router.rs DF 写路径调用替换原 bump_generation | 本批 | 锚点测试 update_expr_multi_row_repro_tests 4/4 全绿 |
| 10-🟡-3 | 🟡 | tests/slt_corpus_runner.rs:213（E0507） | **slt_corpus_runner 编译错误**：resp.error.unwrap_or_else 移动共享引用 | **修复（2026-09-21）**：unwrap_or_else → as_deref().unwrap_or() | 本批 | cargo check --test slt_corpus_runner 0 error |
| 10-🟠-4 | 🟠 | crates/pks-executor/src/select_gsi.rs:22（gsi_field_key 函数新增） | **跨表 SELECT 结果拼接**：EqualityIndex/RangeIndex 键为裸 field，RecordPtr 编码不含表名——A 表谓词查询触发 ensure_global_secondary_index 全表建索引后，B 表再建索引时两表同 key 行 ptr 混入同一桶，probe_gsi lookup 返回跨表 ptr 列表，storage.get(req.table, key) 对同 key 行各命中一次 → SELECT 行翻倍。COUNT(*) 正常排除 storage 双写；同表连续查询不触发（ensure 幂等跳过） | **修复（2026-09-21）**：索引键加表前缀 `"table::field"`（gsi_field_key 函数），跨表桶天然隔离。调用链：build_gsi_records/gsi_update/ensure_global_secondary_index/probe_gsi 全链路加 table 参数，equality.lookup 用前缀键查询。配套：reverse 索引记录的 field 键同样带前缀，remove_ptr 只清本表条目。验证：门禁 r5 100%（145/145）+ 探针 double_repro_v2 9/9 | 修复已验证 ✅ | corpus/pks-native/probe/gsi_cross_table_regress.slt（7 查询全绿回归锚点） |

### 验证结果

- **锚点测试**: update_expr_multi_row_repro_tests 4/4 passed
- **pks-native 门禁 r5**: 100%（145 查询全过，89 语句 86 ok）——**修复后从 r4 98.62% 提升**
- **10-🟠-4 修复验证**: 探针 double_repro_v2 9/9 全绿（跨表谓词查询行翻倍已修复）

### 判别实验记录（10-🟠-4 根因定位链，2026-09-21，已修复）

孤立探针（target/probe-corpus/，slt_corpus_runner 预构建 exe 直跑）：

| 探针 | 内容 | 结果（修复前） |
|:---|:---|:---|
| double_repro.slt | 仅 upd_split 建表+2 INSERT+2 目标查询 | **100% 过**（无翻倍） |
| double_repro_full.slt | pairs_v1 前 110 行 + 目标查询 | 100% 过 |
| double_repro_v2.slt | 前置 upd_t 同形查询（grp='b'）+ 目标查询 | **1 mismatch**（复现） |
| count_probe.slt | COUNT(*) 判别 | **COUNT=6 过**（storage 干净）+ 谓词查询翻倍 |
| shape_probe.slt | 前置不同形态查询（grp='a'，只取 id） | **仍翻倍**（got 无 A 结果混入 → B 行双倍） |
| same_table_probe.slt | 同表两次不同谓词查询 | **不翻倍**（ensure 幂等） |
| count_as_a.slt | 前置 COUNT 聚合（非谓词） | **不翻倍**（filters 空 → 不 ensure） |
| init_first.slt | 先全表查 upd_split 再查 upd_t 谓词再查 upd_split 谓词 | 仍翻倍（全表查 filters 空不 ensure） |

**根因链**：谓词查询 filters 非空 → `ensure_global_secondary_index(table)`（select.rs:139）→ 扫表 gsi_update 压入全局 EqualityIndex（键=裸 field）→ 两表同 (field,value) 行的 ptr（纯 key 编码无表名）混入同一桶 → B 表 probe lookup 返回 [2,3,2,3] → `storage.get(B表, 2/3)` 各命中两次 → 行翻倍。pairs_v1 line 168 的怪异模式（id1×2 但 id4×1）：lookup("grp","a") = [1(A表), 1, 4(B表)] → get(B,1) 两次 + get(B,4) 一次——完美吻合。

**修复**：`gsi_field_key(table, field)` = `"table::field"` 索引键前缀隔离（select_gsi.rs）。修复后全部探针转绿，门禁 r5 100%。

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

注：最小复现已**转正**为 [corpus/pks-native/probe/gsi_cross_table_regress.slt](../../corpus/pks-native/probe/gsi_cross_table_regress.slt)（bug 修复后全绿，翻倍复发即翻红）；本节保留原始复现材料供历史追溯。
