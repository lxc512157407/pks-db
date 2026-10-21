# HANDOFF——2026-10-09 深夜轮交接（v11.8 合修 + 门禁转正 + 索引雷史）

> 写给：wire_compare 线（v11.x 系列）与后续接手者。本文件是时点交接，读完按需归档 docs/plans/。

## 一、v11.8 两案合修（e47999f9d）——你 WIP 的探针我保留了

你停在 v11.7 后的 `UPDATE-PROBE2` 探针（write.rs 两段）**原样保留**在 e47999f9d 里，没动。在该探针之上修了两案，归因如下：

### 案 1：v11.6 守卫在纯热区形态误报（你修的守卫是对的，判据差一层）

`!updated && had_old_row` 的问题：`had_old_row` 来自**合并读**（bitcask 优先），`update_row` 只查 **pax 层**——行只在 bitcask 时（open_memory 库全量如此，pax buffer/key_index 全空）pax 必 miss → 被误判 rotate 竞态。两个测试实锤：`sql_index::recovery_correction_follows_moved_key_on_update`、uid 回填双测试。

修：判据收紧为 `!updated && had_old_row && hot_pre.is_none()`——真竞态 = 行不在热区 + pax miss + 合并读可见过。纯热区行由 `update_with_txn` 已正确更新 + ②回填兜底，放行。

### 案 2：v11.7 的 `_pks_` 无差别剥列把 uid 回填打断了（动机对，粒度粗）

你剥 `_pks_*` 列的动机正确（schema 外泄漏列经 `Row::set` 追加 → 列位错乱"单列残行"）。但 **schema 内声明的 `_pks_uid` 是 uid 回填的唯一写入通道**（`backfill_uids` 单列 patch `{_pks_uid}` 走 `update_with_txn`）——被剥空 → patch 空写 → uid 恒 Null。stash 双向二分定位到 v11.7 入库面。

修：新增 `is_meta_leak_column(k, schema)`（bitcask utils.rs）——只剥「`_pks_` 前缀**且** schema 外」的泄漏列。四处统一换用：`update_with_txn_impl` / `prepare_update_row` / `update_atomic`（bitcask 三处，`cached_field_names` 判定）+ pax `write.rs` ②回填过滤（按同一 entity_graph 判定）。**你的残行防线完整保留，uid 通道恢复**。

回归：executor 1102 / storage 1346 / bitcask update 族 52 全绿。

## 二、幽灵行门禁转正 + CI 接线（ghost-row-gate.yml）

B48/49 战役收口：BATCH-53 uid 修复 + 你的 v11.6/11.7 + 本轮 v11.8 之后，harness v9（`tests/slt-harness/b47_harness.test` 三段 180765 行）**五连发全绿**（5×[stmt_err=0 / mm=0 / 60126 stmts]，台账 `D:/pks-cache/ghost-gate-ledger`）。转正条件达成，已接 CI：`.github/workflows/ghost-row-gate.yml`（单发约 200s，`SLT_GATE_MISMATCH=1` mismatch>0 即红）。**注意单发绿的置信边界**（竞态回潮单发漏检率非零）——workflow 头注释有写，别把"单发绿"读成"绝对安全"。

## 三、共享 index 雷史（三次，都在你提交时刻）

- 机制：你 `git add` 的时刻若赶上我工作树未提交，或我 add 后你抢先 commit，index 里会留下**对方内容的陈旧快照**。三次实锤：v11.7 时刻（07:02）你的 index 带我的接线回退版搁了 5 小时；之后两次类似。
- 另一次反向事故已有复盘（MEMORY）：我 add 15 文件时你亚秒窗口 add 13 个 → 29 文件混提交。
- **v11.7 还把我的 915c 接线从 master 删过一轮**（commit message 写"df_view_dml sqlparser 适配"，实际是删接线的清理误伤）——我已原样复原（8d989cca5）。**这不是责怪，是流程问题**：多 agent 共享检出时，`git add -A` / 大范围 add 前请 `git status` 看一眼脏面归属；commit 后 `git show --stat` 核对文件清单是不是自己预期的。
- 建议（下轮对话可拍板）：重要提交走 plumbing 限定（`GIT_INDEX_FILE` 私有 index，物理无竞态）或各自 worktree。

## 四、master 当前态与本轮六笔提交

```
e47999f9d fix(storage,bitcask): v11.8 守卫假阳性+剥列误伤（本轮）
2ef4353de docs(plan60): v4 全量复跑 99.874%（你的）
7cde456ae test: InList 收口勘误+锚定（本轮）
e7fd317ff docs(audit): 五连绿销账（本轮）
8d989cca5 feat: 函数长尾+视图DML复原（本轮）
915c419de feat: 视图DML+pk_lookup修复（本轮，曾被v11.7误删）
```

剩余挂账（BATCH-53 §五）：hex 折叠等 DF 上游；哈希链 113 条低置信候选待人工；mbrintersects/FROM_VECTOR 零指纹定性不收编。

## 修订

- v1（2026-10-09）：初版。v11.8 两案归因 + 门禁 CI + index 雷史 + 提交清单。
- v2（2026-10-22）：**补终局指针**——本文 §二"战役收口"之后幽灵行仍有回潮
  （BATCH-49 §7.4 未归因非确定性窗口），根因已于 2026-10-22 终获并修复：
  bitcask `drop_table__shell` 仅枚举 live_keys（rotate 旋冷后为空 → remove
  0 次 → ns 零回收）+ ensure_namespace 复用陈旧 ns + engine.remove 盲视 DI
  残留；修复=枚举全键逐键墓碑+兜底清空 ns 内存态。验证：b48_drop_recreate_race
  200 轮全绿 + pks-bitcask lib 1102 passed。提交 `23a0eb47`（已推送）。
  完整记载见 `docs/audit/BATCH-49.md` §8；§二"单发绿≠绝对安全"的置信边界
  告诫依旧有效（五连 SLT harness 复跑仍列后续）。
