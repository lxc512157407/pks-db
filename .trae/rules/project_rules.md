# PKS-DB 项目核心规则

## PAX 数据流模式（核心方法论，必须遵守）

PKS-DB 使用 PAX (Partition Attributes Across) 混合存储格式，数据流遵循固定模式：

```
写入路径：Row → Buffer（行格式，快写） → 满了旋转 → ColumnBlock（列格式，存储）
读取路径：ColumnBlock → 列式处理（快读，cache 友好） → 旋转成 Row → 返回给调用方
```

### 关键原则

1. **写时行格式**：insert 时以 `HashMap<String, Value>` 行格式写入 buffer，快
2. **攒满旋转**：buffer 满 1024 行后，`rotate_from_rows` 一次性转成列式 PaxBlock
3. **读时列格式**：所有扫描/过滤/投影操作都在列格式上进行，逐列处理
4. **最终旋转成行**：处理完成后，列数据直接旋转成 Row 返回给调用方

### 禁止的操作模式

- ❌ 在过滤/处理过程中逐行组装 Row（这是行式数据库思维）
- ❌ 先收集到中间 Vec<CompactValue> 再组装成 Row（多余的中间分配）
- ❌ get_row() 在循环中被大量调用（每次调用都分配 SmallVec + Arc）

### 正确的操作模式

- ✅ 列级过滤：逐列检查条件，构建匹配位图
- ✅ 列级投影：只读需要的列，跳过不需要的列
- ✅ 直接旋转：匹配的 offset 直接从列数据旋转成 Row，零中间分配
- ✅ 批量处理：按列批量操作，不是按行逐条操作

### scan_filtered 正确实现模式

```rust
// 正确：列级过滤 → 直接旋转成行
for offset in 0..block.row_count {
    // 1. 检查过滤条件（列级比较）
    let matched = filter_cols.iter().all(|(col_idx, _, filter_cv)| {
        block.columns[*col_idx].data[offset] == *filter_cv
    });
    // 2. 匹配时直接旋转成行（列 → 行，零中间分配）
    if matched {
        let key = block.keys[offset];
        let mut values = SmallVec::new();
        for col in &block.columns {
            values.push(column_value_to_compact(&col.data[offset]));
        }
        rows.push(Row { key, field_names, values });
    }
}

// 错误：逐行组装（行式思维）
for offset in 0..block.row_count {
    if matched {
        rows.push(block.get_row(offset)); // ❌ 每次都分配
    }
}
```

## 双引擎架构

- **Bitcask 引擎**：OLTP 点查，27ns，行式存储
- **PAX 引擎**：OLAP 扫描，列式存储，Aeris Filter 优化
- 按表选择引擎，不混合使用

## 开发铁律（必须遵守，无例外）

### 铁律一：二进制优先
- 只有**接口层**（DSQP 协议边界）使用 JSON 序列化/反序列化
- 内部存储、传输、处理全部使用**二进制格式**（bincode / 自定义编码）
- 禁止内部模块之间传递 `serde_json::Value`，用 `CompactValue` / `Vec<u8>` 等紧凑类型

### 铁律二：文件长度限制
- **单个文件不超过 500 行**（含空行和注释）
- 超过 500 行必须按**函数或功能**拆分为多个文件
- 拆分原则：一个文件只做一件事

### 铁律三：函数长度限制
- **单个函数不超过 50 行**（含空行和注释）
- 超过 50 行必须提取子函数
- 每个子函数有清晰的命名，表达它做什么

### 铁律四：注释规范
- **模块级注释**：每个文件顶部必须有模块说明（功能、设计决策、论文支撑）
- **函数级注释**：公共函数必须有 doc comment（`///`），说明参数、返回值、副作用
- **关键逻辑注释**：复杂算法、非直觉代码必须有行内注释说明"为什么"
- 注释语言：中文（与项目文档一致）

### 铁律五：修改前备份
- **修改大文件前，先 copy 一份备份**（如 `xxx.rs.bak`）
- 备份用途：
  1. 修改过程中**参照备份**，确保没有丢失已有功能
  2. 防止**误操作**导致代码丢失
- 修改完成、测试通过后，删除备份文件

### 铁律六：写后必须验证持久化
- 使用 `SearchReplace` / `Write` 修改文件后，必须立即 `Read` 回读关键修改片段，确认磁盘内容真的改变。
- 若 `SearchReplace` / `Write` 返回成功但回读未变化，视为**未持久化**，不得声称修复完成。
- 在 Windows 环境中，如连续两次专用工具写入未持久化，允许使用 PowerShell 调用 Windows/.NET 文件 API 兜底写盘：
  - 推荐：`[System.IO.File]::WriteAllText(path, content, [System.Text.Encoding]::UTF8)`
  - 写入后必须再次 `Read` 或等价方式验证关键修改片段。
- 涉及审计修复、Bug 修复、报告状态更新时，最终必须运行 `cargo check --lib`，并明确记录是否零错误。
- 禁止仅凭工具返回“成功”或子代理报告判定已修复，必须以回读源码/编译结果为准。

## 测试规范

- 运行测试：`cargo test --lib <module_name>`
- 运行 benchmark：`cargo bench --bench pax_benchmark`
- 编译检查：`cargo check --lib`
