# Issue：PAX 块 tombstone 无回收——churn 负载内存无界增长

> 状态：**✅ 已修复（2026-08-30，双修）**；遗留第三面（审计累积）确认为设计内行为，非缺陷
> 严重度：🔴 高（长时运行服务内存无界增长 → OOM；嵌入式/一体机形态直接受害）
> 发现者：soak 短跑验证（`tests/soak_tests.rs`）+ 三相对照探针

## ✅ 修复记录（2026-08-30）

**第一层（本 issue 主体）——PAX 块 tombstone 回收**：
`pax_table.rs reclaim_if_sparse`：delete_row 尾部惰性检查，块存活 < 1/2
且空洞 ≥ BLOCK_SIZE/2 时存活行重建为新块（走 register_block 正常登记），
旧块 keys/deleted/columns/bloom 全 take 归还。全空块直接清壳。evicted 块
跳过（tiered 层自管）；aeris 保守不摘（宽松区间只多查一次 key_index）。

**第二层（追查中发现）——bitcask 热区水位**：
小批量写入（<8192 行）全走 bitcask 行存热区；持续写入使表级 EWMA 恒
≥500（is_hot 常真）→ TTL 扫描的常态 rotate 永不触发 → 热区无界
（实测小批量 churn ~1.6MB/轮线性）。修：`backend_impl.rs
insert_many_binary` 尾部加水位检查——热区行数（O(1) AtomicU64 计数）
≥ 8192 即 `rotate_hot_to_cold_force`（与 save() 强制落盘同语义，绕
is_hot 守卫）。

**修复验证**：PaxBackend 直测 30 轮 × 1000 插删 churn 仅 +2MB
（`tests/probe_rotation_tests.rs`：count 归零、库存恒定、语义零回归；
pks-storage 全测试 131 绿与基线一致）。

## 第三面归因（非缺陷，设计内——但内存形态需要轮转策略）

修复后 DSQP 层探针仍有 ~800KB-2.3MB/轮线性增长，追查坐实：**审计日志
WORM 累积**——每 op 一条（值变更含 Old/New JSON 放大），3000 轮探针
实测 `__audit_log` 表 12001 行。这是合规设计（WORM 只写不删 + SM3 链），
非泄漏；但**内存库形态全驻 RAM、无轮转/归档阈值**，长时浸泡必爆预算。
处置建议（另行立项，不阻塞本 issue）：内存形态加审计条数/字节水位，
超限提示落盘归档（pks_sync_append 的 WORM 文件路径已存在）。

## 原始归因（存档）

## 现象

交替写删（churn）负载下进程内存**线性无界增长**，库存行数恒定时依然增长：

| 相 | 配方（3000 轮） | 泄漏率 |
|---|---|---|
| C | 纯 range 删（库存预插，无并发写） | ~9KB/op（干净） |
| A | 批插 50 + `$in` 删 50 | ~86KB/轮 |
| B | 批插 50 + range 删 55 | **~4121KB/轮**（3000 轮 12GB） |

soak 稳态配方（库存恒 229 行）：~90KB/轮，3000 轮从 900MB 爬到 4GB。

## 根因

`pax_table.rs:267 delete_row`：删除仅置 `block.deleted[offset] = true`（逻辑
tombstone）+ `key_index.remove`。**全库无任何块回收/重写路径**——`deleted`
位图只被 scan/filter 读取跳过行（pax_blocks.rs:287/316/340 等），没有任何
vacuum/compaction 消费它：

- 块内全部行删除后，块空间不归还
- 持续 churn 下旧块不断追加、tombstone 后永不回收
- bitcask 热区（L0）同理：`gc_threshold_regions=4` 只管 region 封存，
  内存库形态下封存 region 是否有 GC 未证（本 issue 主因在 PAX 层，bitcask
  次因待查）

证据链：`pax_table.rs:284`（置位后 return true 即结束）；grep 全库
`vacuum|rewrite_block|gc_block|reclaim` 在 pax_backend 下零命中。

## 修复方向（建议，未实施）

1. **块级回收**：块内 deleted 全 true 或存活率低于阈值（如 50%）→ 重写该块
   （compact 存活行到新块，旧块释放）。触发点可选 delete_row 后惰性检查。
2. **后台 vacuum**：定期扫描低存活块批量重写（避免 delete 热路径抖动）。
3. 配套：bitcask 内存形态的封存 region GC 验证。

## 影响面

- 长时运行（>数小时）高 churn 服务（消息队列类、会话类负载）
- 短时/分析型负载不受影响（无删除或删除占比低）
- 24h 浸泡测试在该缺陷修复前**无法通过**（内存预算必爆）——浸泡门挂起，
  修复后重跑

## 时间量级推算（供 SLA 评估）

按 B 相实测 4.1MB/轮（每轮 = 50 插 + 55 删）折算：**每删 1 行净留
~75KB**（含同批插入的块内空洞摊销）。若线上是 10% 更新率的混合负载
（1000 ops/s × 100 删/s），净留存 ~7.5MB/s ≈ **27GB/小时**——不是
"48 小时打爆 4GB"，而是 **~15 分钟 1GB、小时级打爆任何进程预算**。
高 churn 业务在修复前不可上线（结论不变，量级比外部评审估的更凶）。

## 复现

```bash
cargo test --test probe_leak_tests -- --test-threads=1 --nocapture
# 看 [B批量50窄+range删55] 相：~4MB/轮
```
