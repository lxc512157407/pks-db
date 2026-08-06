# 修复任务清单（遗留问题）

> 生成日期: 2026-06-14
> 交叉验证日期: 2026-06-17
> 最后修复日期: 2026-06-18
> 原始问题总数: 92 (A1-A92) + 30 (批次1: H/C/M/WAL系列)
> 已修复: 116 | 已删除: 1 | **遗留: 2 (H49/C7-PAIR1 待实现)**

---

## 批次 1: 安全漏洞修复（H/C/M/WAL 系列）

> 修复日期: 2026-06-17 ~ 2026-06-18
> 验证方式: cargo check --lib 编译通过 + Read 回读确认
> 详细进度: [questions/1.md](../questions/1.md)

| ID | 修复内容 | 涉及文件 |
|----|---------|---------|
| H45 | Montgomery ladder 常量时间标量乘法 | `src/crypto/ec.rs` |
| H46 | hex_to_bytes 奇数长度前补零 | `src/crypto/ec.rs` |
| H48 | SM2 sign/encrypt MAX_RETRIES | `src/crypto/sm2/sign.rs`, `encrypt.rs` |
| H50 | KDF 提取共享模块 | `src/crypto/kdf.rs` |
| H51 | SM2 私钥范围验证 | `src/crypto/sm2/key.rs` |
| H52 | fp12_to_bytes 完整序列化 | `src/crypto/sm9/key.rs` |
| H53 | SM9 sign/wrap MAX_RETRIES | `src/crypto/sm9/sign.rs`, `wrap.rs` |
| H56 | PQ encode metric_code 一致性 | `src/storage/diskann/pq/codec.rs` |
| H10 | Abort 回滚精确定位 INSERT | `src/executor/pipeline/pipeline_serial.rs` |
| H66 | CRDT 递归深度限制 | `src/storage/crdt.rs` |
| H69 | pipeline_condition 边界检查 | `src/storage/pipeline_condition.rs` |
| H70 | 滑动窗口 QPS 限流 | `src/storage/sandbox.rs` |
| H76 | Like regex::escape | `src/executor/compound/helpers.rs` |
| H81 | CSPRNG Session ID | `src/mcp/http_session.rs` |
| H82 | SSE session 校验 | `src/mcp/http_sse.rs` |
| H94 | 移除 nonce 时间戳回退 | `src/storage/secure_record/provider_utils.rs` |
| H99 | SECURE_MAGIC 8字节 | `src/storage/secure_record/types.rs` |
| H100 | SecureRecord nonce 防重放 | `src/storage/secure_record/types.rs`, `record_ops.rs` |
| H124 | Slot Acquire ordering | `src/storage/bitcask/index/slot.rs` |
| C1 | FFI UTF-8 错误码 | `src/lib.rs` |
| M7 | 服务端生成 txn_id | `src/executor/transaction.rs` |
| M8 | 备份 SHA256 校验 | `src/executor/backup_ops.rs` |
| WAL1 | write_record `?` 错误处理 | `src/storage/wal/group_commit_batch.rs` |

**遗留**: H49 / C7-PAIR1（SM9 G2 twist map，需实现 EcPoint2 + Fp2 点运算 + twist 同构）

---

## 批次 A: 遗留问题（A1-A92）

所有 92 个问题已通过源码逐行交叉验证落地。本次（2026-06-17）最后一轮修复：

| ID | 优先级 | 修复内容 | 涉及文件 |
|-----|--------|---------|---------|
| A63 | P0 | rollback 清理 block_indexes 副作用 + insert_many 支持 txn_id 传递 | `bitcask_backend/backend_impl.rs`, `bitcask_backend/insert.rs` |
| A75 | P0 | `txn_id=None` 时不保存快照（非事务操作不需要回滚） | `bitcask_backend/update.rs` |
| A62 | P1 | ZoneMap 自学习策略选择 + `for_each_value_in_regions` 保留为备选路径 + `has_sorted_index` / `for_each_value_at_ptrs` 补充实现 | `bitcask/engine/mod.rs`, `bitcask/engine/open.rs`, `bitcask/engine/scan.rs`, `bitcask/engine/direct_scan.rs` |
| A26 | P2 | GustAnnScheduler 接入 router batch_search，移除 dead_code 标记 | `vector/engine_router/router_core.rs`, `router_search.rs`, `turbo_quant/scheduler.rs` |
| A11 | P3 | 语义缓存淘汰策略改为真正的 LRU（新增 `last_accessed` 时间戳） | `vector/semantic_cache/cache_core.rs` |
| A33 | P3 | `search_with_rbac` 使用 `make_search_filter()` 消除 dead code | `vector/store/features.rs` |

**A10 之前已修复**：`config_id` 编码过滤信息的逻辑在 `self_learning/core.rs:150-159` 中已存在，不属于遗留问题。

---

## 修复统计

| 状态 | 数量 | 说明 |
|------|------|------|
| ✅ 已修复 | 91 | 所有问题均已通过源码验证落地 |
| 🗑️ 已删除 | 1 | 问题所属代码已移除 |
| **合计** | **92** | — |
