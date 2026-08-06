# executor/utils.rs 审计报告

> 审核日期: 2026-08-07 | 审核人: AUDIT-SOP 逐模块复核
> 覆盖文件: src/executor/utils.rs (~420L)
> 注: 本文件为 executor 模块通用辅助函数，被 DML/聚合/JOIN/索引等多个执行路径共用

---

## 模块概览

| 文件 | 行数 | 核心职责 |
|------|------|----------|
| src/executor/utils.rs | ~420 | 过滤条件解析/复合查询检测/JOIN表检测/向量与文本索引清理/自动嵌入 |

---

## 审计发现

### 🟡-1: `remove_vector_index` / `remove_text_index` 锁中毒仅记录日志，索引残留无补偿

**文件**: `src/executor/utils.rs:87-127`
**严重度**: 🟡 低 (已有 tracing::error，但无重试/补偿)

**描述**:
```rust
let mut stores = match self.vector_stores().write() {
    Ok(s) => s,
    Err(e) => {
        tracing::error!(..., "vector_stores 写锁中毒，索引清理未执行（索引残留）");
        return;
    }
};
```
当 `vector_stores()` 或 `text_indexes()` 的 `RwLock` 中毒时，函数直接 return，导致：
- 删除行后向量索引残留（后续向量搜索可能返回已删除行）
- 删除行后文本索引残留（后续文本搜索可能返回已删除行）

**实际风险**:
- 中毒本身是罕见事件（仅 prior writer panic 时才触发）
- 但一旦触发，索引与数据不一致持续到下一次重建或进程重启
- 当前代码有 B130 注释表明这是有意为之（"记录 error 而非静默忽略"），但"记录后直接返回"仍属静默失败

**建议**: 
- 对中毒场景添加 `tracing::warn!` 的同时，记录 `(table, key)` 到待补偿队列，由后台线程重试
- 或至少在 `PksDb::drop_table` / `PksDb::delete` 的调用方做最终一致性检查

---

### 🟡-2: `auto_embed_if_needed` 对 schema embed 字段为空时回退到全局常见字段，语义模糊

**文件**: `src/executor/utils.rs:155-213`
**严重度**: 🟡 低 (行为符合注释，但用户容易误判)

**描述**:
```rust
let text = if !embed_field_names.is_empty() {
    embed_field_names.iter().find_map(|f| data.get(f).and_then(|v| v.as_str()))
} else {
    // 无 schema 配置：检查全局 embed 是否启用
    let embed_enabled = self.embed_config().read().map(|c| c.enabled).unwrap_or(false);
    if !embed_enabled { return; }
    // 尝试常见文本字段
    data.get("$text").or_else(|| data.get("content")).or_else(|| ...).and_then(|v| v.as_str())
};
```
当 schema 未配置 `embed: true` 字段时，函数回退到全局 `embed_config.enabled` + 硬编码常见字段名（`$text`/`content`/`text`/`body`/`description`/`title`）。这导致：
- 用户可能期望"无 schema 配置时不自动嵌入"，但实际仍会嵌入
- 硬编码字段名随业务变化可能遗漏或误匹配

**建议**: 
- 文档化明确："auto_embed 的 fallback 行为是嵌入常见文本字段，若只想对 schema 声明的字段嵌入，需显式关闭全局 embed"
- 或将硬编码列表改为可配置项

---

## 正面发现（已正确实现）

1. **extract_table_filters 纯函数** (utils.rs:20-41): 独立函数不依赖实例状态，便于单元测试；正确区分多表格式（filters key=table）和单表格式（filters key=field）。

2. **has_compound_filters 早停** (utils.rs:44-48): `any()` 短路评估，发现 `$or/$and/$not/$nor` 立即返回 true，避免不必要的 further 处理。

3. **锁中毒 tracing::error** (utils.rs:92-98, 118-123): B130 修复后，vector_stores 和 text_indexes 的中毒场景均有结构化日志（包含 table/key/error），便于事后排查。

4. **create_manager_from_config 三层回退** (auto_embed.rs:89-149): 插件 → EmbedPreset → 错误，每层都有明确的错误返回，不会静默降级到不期望的 provider。

---

## 总结

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 must-fix | 0 | - |
| 🟠 should-fix | 0 | - |
| 🟡 suggestion | 2 | 索引残留补偿 + auto_embed fallback 语义文档化 |

**整体评价**: utils.rs 作为 executor 的公共辅助模块，代码质量良好。两个 🟡 发现均为边缘场景的防御深度不足，不影响主路径正确性。
