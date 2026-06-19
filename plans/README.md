# PKS-DB 并行开发计划总览

> 本目录将 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 拆分为 10 个可独立执行的 Plan，支持多窗口并行开发。

---

## 依赖关系图

```
Plan 1 ──┬──→ Plan 4 ──→ Plan 5 ──→ Plan 6 ──→ Plan 8 ──→ Plan 9 ──→ Plan 10
         │                │                          ↑
Plan 2 ──┤                │                          │
         │                └──────────────────────────┤
Plan 3 ──┘                                           │
                                                     │
Plan 7 ──────────────────────────────────────────────┘
```

---

## Plan 列表

| Plan | 名称 | 目标 | 预计周期 | 依赖 |
|------|------|------|----------|------|
| [plan1.md](plan1.md) | 配置系统与错误处理 | `PksConfig` + 分层配置 + 分层错误 | 1 周 | 无 |
| [plan2.md](plan2.md) | P0 安全问题修复 | 国密时序/清零/AAD | 1 周 | 无 |
| [plan3.md](plan3.md) | P0 数据正确性修复 | buffer_compact/WAL 空更新/ZoneMap | 4-5 天 | 无 |
| [plan4.md](plan4.md) | 全局静态变量治理 | 27 个全局变量实例化 | 2 周 | Plan 1 |
| [plan5.md](plan5.md) | 架构正交化改造 | Pipeline + TableHandle + 控制面/数据面 | 2-3 周 | Plan 1, 3, 4 |
| [plan6.md](plan6.md) | 插件化架构落地 | trait + registry + 核心模块插件化 | 1.5-2 周 | Plan 1, 5 |
| [plan7.md](plan7.md) | 代码质量治理 | 文件拆分/clippy 零 warning | 1 周 | 无 |
| [plan8.md](plan8.md) | 100.md 专项修复 | GPU/列存/持久化/内存/SM9/DBSP | 3-4 周 | Plan 2, 3, 5, 6 |
| [plan9.md](plan9.md) | 测试与验证体系 | 独立测试/CI/全量回归 | 贯穿全程 | Plan 1, 4 |
| [plan10.md](plan10.md) | 文档与基础工具 | 诚实标记/CLI/备份/metrics | 1 周 | Plan 5, 6 |

---

## 启动建议

### 第一波并行（Week 1-2）

可同时开 4 个窗口：

- **窗口 A**：Plan 1（配置系统）
- **窗口 B**：Plan 2（P0 安全）
- **窗口 C**：Plan 3（P0 数据）
- **窗口 D**：Plan 7（代码质量）

### 第二波并行（Week 3-4）

- **窗口 E**：Plan 4（全局静态变量，需 Plan 1 完成）
- 继续 Plan 2/3/7 收尾

### 第三波并行（Week 5-8）

- **窗口 F**：Plan 5（架构正交化）
- **窗口 G**：Plan 9（测试基础设施）

### 第四波并行（Week 9-12）

- **窗口 H**：Plan 6（插件化）
- **窗口 I**：Plan 8（100.md 修复）

### 收尾（Week 13-14）

- **窗口 J**：Plan 10（文档与工具）
- 最终回归：Plan 9

---

## 协作纪律

1. **每个 Plan 独立分支**：建议 `feature/plan1-config`、`feature/plan2-security` 等。
2. **每天同步一次**：各 Plan 负责人更新各自 plan 文件中的状态列。
3. **跨 Plan 冲突解决**：任何修改 `src/executor/mod.rs`、`src/engine.rs`、`src/config.rs` 等核心文件时，先通知相关 Plan 负责人。
4. **禁止直接修改 LANDING_PLAN.md**：状态更新在各自 plan 文件中进行，最后统一汇总。
5. **文件移动用 `git mv`**：拆分文件时保留 Git 历史。

---

## 总步骤数

10 个 Plan 合计 **154 个步骤**，与 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 保持一致。
