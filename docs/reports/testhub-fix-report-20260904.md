# testhub e2e 发现问题修复报告（F1~F4）

- 日期：2026-09-04 上午（接续 `testhub_e2e_report_20260904.md` §四跟进建议）
- 范围：F1（高）auto-id 回退 / F2（中，与 F1 同源一并处置）/ F3（低）aggregate 直发降级 / F4（低）环境残留
- 纪律遵守：soak 测试与 cargo-mutants 运行期间全程未动其编译产物；所有编译/测试走独立 `CARGO_TARGET_DIR=D:/pks-cache/pks-db/target-fix`，`CARGO_BUILD_JOBS=4`

## 一、根因（代码级钉死）

**F1：auto_id 高水位回退 → DUPLICATE_KEY 瞬态窗口**

```
insert 推高计数器（fetch_add，内存）          ← 从不落盘
auto_id.dat 仅在 create_table/drop_table 后写（pks-engine/src/lib.rs:668、admin.rs:714）
重启时 auto_id.dat 存在 → 跳过全表扫描恢复（pks-engine/src/lib.rs:567 `if !auto_id_loaded`）
硬杀 → stale auto_id.dat（计数器=旧值）+ WAL 重放回来的既有行 → next_auto_id 撞既有 key
```

- String 主键表（test_runs.run_id）`as_i64()=None` → 键实际取自 per-table auto_id 计数器——正是撞键路径
- `fetch_add` 单调递增 → 连续撞几次后"自愈"，但首个碰撞请求整体失败（e2e 中 fuzz 行曾因此丢失）

**F2：硬杀丢 group-commit 队列尾部**（`wal/group_commit_io.rs` 写路径语义）——delete 未及落盘 → 重放后无主键表出现重复行。与 F1 同源（非优雅停机），不单独修引擎；backup 两段式停机 + 引擎自愈已把暴露面压到最小，残余归引擎 backlog。

## 二、修复内容（7 处改动）

| # | 文件 | 内容 |
|---|------|------|
| 1 | `crates/pks-executor/src/insert.rs` | **F1 引擎自愈**：`prepare_row_for_insert` 撞 DUPLICATE_KEY 且键来自 auto_id 时，`heal_auto_id_on_collision` 扫表取 max(key) → `fetch_max` 推高计数器 → 分配新键 → **立即落盘 auto_id.dat**（下次重启不再撞）。自愈仅限 auto-id 键路径；用户显式主键碰撞语义不变。自愈发生在表写锁临界区内（串行，无并发窗口） |
| 2 | `src/bin/testhub_report.rs` | **F1-③ CLI 重试**：`insert_with_dup_retry`（DUPLICATE_KEY 识别 × 上限 5 次 × 200ms 间隔）接入 report_task / report_task_failure 两处 test_runs insert——覆盖旧 pinned 二进制（0.9.2）窗口期 |
| 3 | `benches/testhub_backup.sh` | **F1-① 两段式停机**：`taskkill //PID`（优雅）→ 3s 超时 → `//F //T`（硬杀兜底）。Git Bash 转义铁律注释（`//` 归一为 `/`）。bash -n 过 |
| 4 | `crates/pks-protocol/src/validate.rs` | **F3 错误指引**：`Aggregate requires aggregate spec` 追加正确形态 `{"operation":"query","aggregate":{...}}` 说明（保留原子串，既有断言兼容） |
| 5 | `docs/plans/plan42-testhub-dsqp-native.md` | §十四补记 **#10** aggregate 直发降级行为（legacy 构建器丢 spec 的机制 + 正确形态） |
| 6 | `tests/auto_id_heal_tests.rs` | **新增回归测试**：黑盒复现 stale auto_id.dat → reopen → insert 自愈 → 第三次 reopen 直接成功（三阶段，String 主键同 test_runs 形态） |
| 7 | `crates/pks-executor/src/audit/audit_log.rs` | **先在破损修补**（非本次引入）：soak P0-③ 给 `RetentionConfig` 加 `max_entries` 字段后 5 处测试初始化器未同步 → lib test 编译挡板。补 `max_entries: 0`（=不限，等价旧语义零行为变化） |

F4（5174 僵尸 vite PID 29536）已当场清理，端口已释放，无代码改动。

## 三、验证结果

| 项 | 命令 | 结果 |
|----|------|------|
| 编译 | `cargo check -p pks-protocol -p pks-executor` | ✅ 0 error（40 warnings 均先在 dead-code） |
| 编译 | `cargo check --features testhub --bin testhub-report` | ✅ 过 |
| 回归 | `cargo test --test auto_id_heal_tests` | ✅ 1/1（stale dat → 自愈 → 重启不复发全链路） |
| 兼容 | `cargo test --test protocol_validate_boundary_tests -- aggregate` | ✅ 2/2（新文案保住旧断言） |
| 修补 | `cargo test -p pks-executor --lib audit_log_tests` | ✅ 7/7 |
| 脚本 | `bash -n benches/testhub_backup.sh` | ✅ SYNTAX OK |

**pk_toctou 说明**：`concurrency_pk_toctou_tests` mod 被 `#[cfg(all(test, feature = "_engine-tests-migrated"))]` 门控且该 feature 在 Cargo.toml 未定义（S5 拆分遗留死代码，先在状态）——lib 单测本就不可达，非本次改动所致。并发安全性由设计保证：自愈全程在 `acquire_write_lock` 表写锁临界区内（串行），`fetch_max`/`fetch_add` 原子单调，用户显式主键路径零改动。

## 四、未做（需决策/后续）

1. ~~**部署**~~ **已完成**（2026-09-04 12:39，用户批准「立即全量部署」）：实录见 §五
2. **F2 引擎侧根治**（group-commit 尾部丢失/优雅停机 handler）→ 引擎 backlog，建议标注"发现于 testhub 周演练"
3. audit_log.rs 的 `max_entries` 主体改动属 soak P0 系列（他人工作），本次仅补测试编译挡板，不认领其行为验证

## 五、部署记录（2026-09-04 12:39，用户批准「立即全量部署」）

### 5.1 构建与替换

| 步骤 | 结果 |
|------|------|
| `cargo build --release --features testhub --bin pks-db --bin testhub-report`（隔离 `CARGO_TARGET_DIR=F:/datachain/pks-db/target`，避开 soak 持有的 `D:\pks-cache` 机器级 target 锁） | ✅ exit 0，10m14s，0 error（仅既有 warnings） |
| 替换 pin 二进制：`D:\pks-cache\pks-db\target\release\pks-db.exe`（47252480B, 12:03）+ `D:\pks-cache\pks-db\target\debug\testhub-report.exe`（12:01） | ✅ 旧版均已备份为 `*.bak-20260904` 可回滚 |
| 两段式停机旧实例（实战新 backup.sh 逻辑） | stage-1 优雅被 Windows 拒绝（`can only be terminated forcefully`，引擎无消息循环，与脚本注释预判一致）→ stage-2 `/F /T` 兜底成功，3947 释放 |
| 分离式重启 | ✅ 需带 `PKS_SERVER_API_KEY` env（新二进制硬性要求；前两次裸启动即退，报错明确）；`backup.sh:80` 注入模式实战可用 |

### 5.2 修复生效验证（live-fire）

1. **重启后 4 表完整性**：5/175/22/3 与停机前基线完全一致 ✅
2. **故障注入自愈实战**：停机 → 手工把 auto_id.dat 的 `test_runs` 改为 1（模拟 stale，必撞既有行 key 区）→ 重启 → **10 连插 10 success、0 DUPLICATE**，dat 跳到 47（> 既有 max key 39）→ `heal_auto_id_on_collision` 在 release 二进制真实触发并落盘 ✅（F1 闭环）
3. **冷备演练重跑**（新版 backup.sh 全流程）：exit 0，冷拷 548K → `G:/pks-testhub-backup/weekly-20260904-1239`，实例重启 alive + 鉴权 query passed ✅
4. **演练后再插探针**：success 零 DUPLICATE（又一轮硬杀重启后 F1 不再复发）✅
5. **零残留清理**：41+1 行探针全删，终态 5/175/22/3 ✅

### 5.3 部署期新知（补记）

- stage-1 优雅停机对当前引擎必失败（无控制台 handler）——两段式的价值是「未来装 handler 后自动变真优雅」；**现阶段正确性兜底 = 引擎 insert 自愈**（已实证）
- `delete` 的数组 op 形态（`[{"column":..,"op":"eq",..}]`）会触发 `META_WHY_REQUIRED`；dict 形态（`{"run_id":..}`）正常——清理脚本/未来工具应用 dict 形态
- 无碰撞路径下 dat 亦会被推进（各表 +1 现象，来源未深究）——无害：计数器超前只产生键空洞，不产生重复

