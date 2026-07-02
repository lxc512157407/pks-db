# PKS-DB 功能缺失清单（todo!/TODO 存量）

> **生成方式**：`bash scripts/check-unimplemented.sh` 反证扫描 + `.unimplemented-ignore` 白名单对齐
> **维护原则**：白名单只减不增（铁律 9），每修复一条即从本文件和 `.unimplemented-ignore` 同步删除
> **CI 阻断**：新增 `todo!`/`unimplemented!`/`TODO:`/`FIXME:` 会阻断 PR，除非同步加入白名单并说明理由

---

## 概览

| 类型 | 数量 | 阻断级别 |
|------|------|---------|
| `unreachable!` / `unimplemented!` 宏 | 11 | Error（数学不变量/弃用代码） |
| `TODO` / `FIXME` 注释标记 | 23 | Error（待实现功能） |
| **合计** | **34** | |

---

## 一、宏调用（11 处）

### 1.1 `unreachable!` — 数学不变量分支（9 处）

语义：用于数学上不可达的分支（密码学窗口/状态机不变量），属合法防御性编程。

| 文件 | 行 | 上下文 | 状态 |
|------|----|----|------|
| [fp12.rs](file:///f:/datachain/pks-db/src/crypto/field/montgomery/types/fp12.rs#L315) | L315 | 2-bit 窗口只能是 10/11 | 保留（不变量） |
| [fp12.rs](file:///f:/datachain/pks-db/src/crypto/field/montgomery/types/fp12.rs#L330) | L330 | 同上 | 保留（不变量） |
| [final_exp_mont.rs](file:///f:/datachain/pks-db/src/crypto/sm9/pairing/final_exp_mont.rs#L216) | L216 | highest 2-bit window can't be 0 | 保留（不变量） |
| [final_exp_mont.rs](file:///f:/datachain/pks-db/src/crypto/sm9/pairing/final_exp_mont.rs#L230) | L230 | 同上 | 保留（不变量） |
| [hash.rs](file:///f:/datachain/pks-db/src/crypto/sm3/hash.rs#L68) | L68 | while 条件保证切片长度 64 | 保留（不变量） |
| [insert.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/insert.rs#L99) | L99 | NeedGrow 内部处理不变量 | 保留（不变量） |
| [insert.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/insert.rs#L173) | L173 | 同上 | 保留（不变量） |
| [call.rs](file:///f:/datachain/pks-db/src/executor/call.rs#L120) | L120 | match 穷尽分支 | 保留（不变量） |
| [pipeline_parallel.rs](file:///f:/datachain/pks-db/src/executor/pipeline/pipeline_parallel.rs#L134) | L134 | 管线并行不变量 | 保留（不变量） |

### 1.2 `unimplemented!` — 弃用/迁移中（2 处）

| 文件 | 行 | 上下文 | 状态 |
|------|----|----|------|
| [backend_impl.rs](file:///f:/datachain/pks-db/src/storage/bitcask_backend/backend_impl.rs#L13) | L13 | open() 已迁移到 open_path/open_memory | 待删除（迁移完成后删函数） |
| [wide_msvc.rs](file:///f:/datachain/pks-db/src/crypto/field/montgomery/wide_msvc.rs#L52) | L52 | Comba 双 chain 弃用版（hi/lo bug） | 待删除（死代码清理） |

---

## 二、TODO 注释标记（23 处）

### 2.1 S-3 instance-ize 全局静态重构（15 处）

语义：已立项的全局 static 重构计划（见 `docs/roadmap.md`），将全局静态变量改为实例字段以支持多实例隔离。

| 文件 | 行 |
|------|----|
| [result_cache.rs](file:///f:/datachain/pks-db/src/cache/result_cache.rs#L18) | L18 |
| [result_cache.rs](file:///f:/datachain/pks-db/src/cache/result_cache.rs#L23) | L23 |
| [result_cache.rs](file:///f:/datachain/pks-db/src/cache/result_cache.rs#L34) | L34 |
| [gc_worker/worker.rs](file:///f:/datachain/pks-db/src/storage/gc_worker/worker.rs#L10) | L10 |
| [camal_tuner/mod.rs](file:///f:/datachain/pks-db/src/storage/camal_tuner/mod.rs#L29) | L29 |
| [camal_tuner/mod.rs](file:///f:/datachain/pks-db/src/storage/camal_tuner/mod.rs#L35) | L35 |
| [audit_log.rs](file:///f:/datachain/pks-db/src/protocol/audit_log.rs#L35) | L35 |
| [dispatch_guard.rs](file:///f:/datachain/pks-db/src/executor/dispatch_guard.rs#L11) | L11 |
| [dispatch_guard.rs](file:///f:/datachain/pks-db/src/executor/dispatch_guard.rs#L23) | L23 |
| [dispatch_guard.rs](file:///f:/datachain/pks-db/src/executor/dispatch_guard.rs#L33) | L33 |
| [ttl.rs](file:///f:/datachain/pks-db/src/storage/ttl.rs#L28) | L28 |
| [materialized_view.rs](file:///f:/datachain/pks-db/src/storage/materialized_view.rs#L85) | L85 |
| [row_cache.rs](file:///f:/datachain/pks-db/src/cache/row_cache.rs#L20) | L20 |
| [http_session.rs](file:///f:/datachain/pks-db/src/mcp/http_session.rs#L11) | L11 |
| [plan_cache.rs](file:///f:/datachain/pks-db/src/cache/plan_cache.rs#L28) | L28 |

**注**：`filter_plan.rs:62` 也是 S-3 同类，单独列出：
| [filter_plan.rs](file:///f:/datachain/pks-db/src/cache/filter_plan.rs#L62) | L62 |

### 2.2 功能补全 TODO（7 处）

| 文件 | 行 | 内容 | 关联 |
|------|----|------|------|
| [executor/mod.rs](file:///f:/datachain/pks-db/src/executor/mod.rs#L61) | L61 | 全局静态变量重构计划 | H1/ENT1/CA1 |
| [sm9/g2.rs](file:///f:/datachain/pks-db/src/crypto/sm9/g2.rs#L328) | L328 | 应当乘以 G2 余因子 h2 | A-57 |
| [store/search.rs](file:///f:/datachain/pks-db/src/storage/vector/store/search.rs#L211) | L211 | 引擎层返回 visited_count 信号 | 优化 |
| [router_core.rs](file:///f:/datachain/pks-db/src/storage/vector/engine_router/router_core.rs#L187) | L187 | remove 追踪优化（替换后可能"复活"） | 优化 |
| [region/helpers.rs](file:///f:/datachain/pks-db/src/storage/bitcask/region/helpers.rs#L92) | L92 | V2 zone map 构建（恢复时补充） | 恢复路径 |
| [engine/config.rs](file:///f:/datachain/pks-db/src/engine/config.rs#L78) | L78 | 未消费配置清单（hnsw 等） | S1.24 |
| [sm2_solinas_bench.rs](file:///f:/datachain/pks-db/src/bin/sm2_solinas_bench.rs#L2) | L2 | fix imports（benchmark bin，已被 bin/ carve-out 豁免） | benchmark |

### 2.3 已修复（白名单待清理，2 处）

以下条目对应的 TODO 已在实际代码中修复/删除，白名单条目冗余，下次清理时移除。

| 文件 | 行 | 备注 |
|------|----|------|
| [bitcask/engine/mod.rs](file:///f:/datachain/pks-db/src/storage/bitcask/engine/mod.rs#L280) | L280 | TODO(A-44) 已修复，代码已是正常逻辑 |
| [sm2_solinas_bench.rs](file:///f:/datachain/pks-db/src/bin/sm2_solinas_bench.rs#L2) | L2 | bin/ 目录已被 Test carve-out 豁免，白名单条目多余 |

---

## 消减计划

| 优先级 | 任务 | 预计消减条数 |
|--------|------|------------|
| P0 | 删除已修复的 2 条冗余白名单 | 2 |
| P1 | S-3 instance-ize 全局静态重构完成 | 16 |
| P2 | unimplemented! 弃用代码清理（backend_impl / wide_msvc） | 2 |
| P3 | 功能补全 TODO 逐条实现 | 7 |
| P4 | unreachable! 不变量保留（合法防御，不消减） | 0（保留） |
| **合计** | | **27 可消减 / 7 保留** |
