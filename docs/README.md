# 归档文档说明

> **更新日期**: 2026-06-12
> **统一文档**: [PROJECT_STATUS.md](./PROJECT_STATUS.md)

---

## 📁 文档整合

以下 3 个文档已整合到统一文档 `PROJECT_STATUS.md`：

| 旧文档 | 状态 | 新文档对应章节 |
|--------|------|---------------|
| [roadmap.md](./roadmap.md) | 📄 归档 | 版本路线图 + 论文调研 |
| [development-status.md](./development-status.md) | 📄 归档 | 已完成功能清单 |
| [benchmark_vector_results.md](./benchmark_vector_results.md) | 📄 归档 | 性能基准测试结果 |

**原因**: 3 个文档内容重复，维护成本高，难以保持一致性。

---

## 📋 当前活跃文档

| 文档 | 用途 | 维护优先级 |
|------|------|-----------|
| **[PROJECT_STATUS.md](./PROJECT_STATUS.md)** | 📊 **主文档** - 状态总览 + 路线图 | ⭐⭐⭐ 最高 |
| [cross_validation_report.md](./cross_validation_report.md) | 🔍 代码交叉验证报告 | ⭐⭐ 高 |
| [multi_engine_final_report.md](./multi_engine_final_report.md) | 📈 多引擎性能对比报告 | ⭐⭐ 高 |
| [DSQP_V05_DESIGN.md](./DSQP_V05_DESIGN.md) | 📝 DSQP 协议设计文档 | ⭐ 中 |
| [ARCHITECTURE.md](./ARCHITECTURE.md) | 🏗️ 架构设计文档 | ⭐ 中 |

---

## 🔄 文档更新规则

### 主文档 (PROJECT_STATUS.md)

**更新频率**: 每次版本变更后立即更新

**更新内容**:
1. 版本路线图（基于代码验证）
2. 功能状态（✅ / ⚠️ / ❌）
3. 性能数据（基准测试结果）
4. 下一步行动（P0/P1/P2）

**更新流程**:
```
代码变更 → 交叉验证 → 代码验证 → 更新 PROJECT_STATUS.md
```

### 交叉验证报告 (cross_validation_report.md)

**更新频率**: 每季度或重大版本变更前

**更新内容**:
1. 文档声明 vs 代码实际状态
2. 代码已存在但未集成的功能
3. 禁止重复造轮子的警告

---

## ⚠️ 警告

### 已知文档声明错误

| 版本 | 声明 | 实际情况 | 状态 |
|------|------|----------|------|
| v3.1 | ✅ 已完成（WAL + LZ4 + rayon） | ⚠️ 部分完成 - 仅 WAL 集成 | 已修正 |
| v3.2 | ⚠️ Bloom Filter 待开发 | ✅ PAX 端已集成 | 已修正 |
| v3.4 | ⚠️ insert 路径待集成 | ⚠️ 集成状态未确认 | 需确认 |

### 禁止重复造轮子

以下功能代码已存在，开发前必须检查：

- [ ] HNSW 持久化 → `src/storage/vector/persist.rs`
- [ ] Auto-Embedding → `src/storage/auto_embed.rs`
- [ ] 查询计划缓存 → `src/cache/plan_cache.rs`
- [ ] DiskANN → `src/storage/diskann/`
- [ ] Bloom Filter → `src/storage/bloom.rs`

---

## 📞 维护联系

如有文档更新需求或发现不一致，请：
1. 先检查 [cross_validation_report.md](./cross_validation_report.md)
2. 更新 [PROJECT_STATUS.md](./PROJECT_STATUS.md)
3. 同步更新相关归档文档（如需要）

---

*文档整合完成时间: 2026-06-12*