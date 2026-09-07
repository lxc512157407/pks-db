# Plan 46 — 嵌入式内存战役：构建裁剪 × 分配器归因 × 缓存标定

> **日期**：2026-09-05｜ **状态**：🟡 起草中
> **前置**：plan43（M 线降观察）/plan45（S 线）终局归档

## 1. 战役背景

v8 soak 24h 终局：
- **peak_mem=469MB**，终值 459MB
- 启动基线 272MB（引擎空载）
- 差距 197MB 为负载占用

嵌入式数据库叙事要求：SQLite 空载 ~5MB，极限嵌入式场景 50-100MB 量级。469MB 对嵌入式还是太重。

## 2. 战役序列（按性价比排序）

### ① 形态化构建解剖（2026-09-05 用户纠偏后修订）

> **纠偏记录**：初版草案误用 SQLite 思维把 ai-native/vector-search/graph/fulltext 划进"嵌入式用不上"——用户反问"嵌入式不会用 AI 的图向量？"点破：**PKS-DB 嵌入式形态的差异化恰恰是 AI 原生能力**（本地 RAG/记忆/图谱，DSQP memory/graph/混合搜索依赖）。砍掉 AI 能力的嵌入式 = 又一个 SQLite，没有存在理由。真正的形态分界线是**部署拓扑**（distributed=单进程无 Raft），不是 AI 能力。

**目标**：正向定义 `embedded` 形态 feature，回答"嵌入式（含 AI 核心）底线是多少"

**形态 feature 定义（待用户拍板 crypto-gm）**：
```toml
embedded = ["vector-search", "fulltext", "ai-native", "graph"]
# 砍：distributed（形态分界线：单进程无 Raft）/ gpu（边缘无 GPU，桌面可 embedded,gpu）
# 场景可选：learned-index / spatial / approx-query / mat-view / crypto-gm（关=明文+API Key fallback）
# 构建：cargo build --release --no-default-features --features embedded
```

**首次实测（2026-09-05，结论修正）**：
```bash
cargo check --no-default-features --features embedded  # → 5 错误
```
- 错误模式：11 参数签名 vs 12 参数调用（E0061）+ 参数错位（E0308）
- **根因定位**：不是 embedded feature 组合问题——pks-distributed 在 pks-engine 里是 optional=true，不开 distributed 就不会编译进来
- **真正根因**：同事 WIP 改动在 engine_config.rs 引入的 cfg 条件不一致（调用点传 12 参数含 distributed，lib.rs:230 签名端 cfg 组合导致参数个数不匹配）
- **下一步**：等同事提交 engine_config.rs 后，用干净 HEAD 重新验证；如仍红，则需修复 engine_config 的 cfg 适配（feature-gate 真债）

**pks-executor feature 组合矩阵实测（2026-09-07，7 组全绿）**：
```bash
# check 5 组：mat-view 单开 / spatial+mat-view / vector-search+fulltext+mat-view / 裸开 / default 全开
# clippy 2 组：vector-search+fulltext / learned-index
```
- 组合矩阵首跑暴露 3 处 feature 门真债，已清偿：
  1. **mat-view 单开 E0277**：`pks-executor/Cargo.toml` 的 `mat-view` 缺 `pks-storage/approx-query` 转发——create/drop_view 收 `&dyn TableChangeNotifier`（trait 在 pks-approx，impl 在 pks-storage/approx-query 门下），不转发则单开时找不到 impl。已补 `mat-view = ["dep:pks-matview", "pks-storage/approx-query"]`
  2. **import 未按方法门收窄**（`graph_altindex_camal_ops.rs`）：`PksError/PksResult`、`serde_json::json`、`HashMap` 等在 graph/learned-index 全关时 unused——已加 `#[cfg(any(feature = "graph", feature = "learned-index"))]`；`DsqpErrorCode` 仅 learned-index 方法用，单独 `#[cfg(feature = "learned-index")]`
  3. **跨档 unused_variables**（`text_hybrid_ops.rs`）：`resolve_query_vector` 的 query_text 仅 ai-native 档 AutoEmbed 回退消费——已加 `#[cfg_attr(not(feature = "ai-native"), allow(unused_variables))]`
- 修复后 7 组全部 exit=0（存量 unused 告警不计），pks-common 健康探测 0 错误
- 对本战役意义：executor 层 feature 组合矩阵已绿，形态裁剪（§2①）在 executor 层无障碍；engine 层 engine_config.rs cfg 债仍待同事提交后复验

**分析维度**：
1. 二进制体积：default 全量 46MB（已测，pks-db.exe）→ embedded 形态 ?
2. 启动基线内存：272MB → ?（**注意**：AI 能力常驻结构（HNSW/分词词表/图谱）属能力代价非浪费，按形态分别报账）
3. 600s soak 短程 A/B：default vs embedded 对照

**预期收益**：若纯嵌入式降到 100MB 基线，嵌入式叙事就成立了。

### ② 台阶棘轮归因（164MB 嫌疑）

**目标**：归因 GC 后地板从 305→422→469 抬高的 ~164MB

**嫌疑 1**：Windows 堆分配器 free 后不归还 OS
**嫌疑 2**：Rust 默认 jemalloc 在 Windows 上的行为
**嫌疑 3**：某处缓存未释放

**做法**：
```bash
# 方案 A：全局分配器换成 mimalloc
RUSTFLAGS="-C allocator=mimalloc" cargo build --release ...

# 方案 B：jemalloc
RUSTFLAGS="-C allocator=jemalloc" cargo build --release ...

# 对照：默认（Rust system allocator）
```

**验证**：各跑 600s soak，观察 GC 回落后的地板是否不同。

### ③ M3 上限标定（record_cache 26 倍过量）

**已知**：record_cache 上限 65,536 vs 负载活集 2,500 行，过量 26 倍。

**做法**：画三轴曲线
- X 轴：PKS_RECORD_CACHE_MAX（256/512/1024/2048/4096）
- Y 轴：d 延迟（ms）
- Z 轴：缓存命中率

**嵌入式推荐档**：找到"延迟可接受 + 内存够用"的甜蜜点。

### ④ S4b 接线（依赖①②结论）

**目标**：MemoryArbiter 的 total_budget_mb 配置值推荐档

**依赖**：①② 归因清楚后，按实测峰值倒推默认预算值。

## 3. 验收门

| 里程碑 | 验收条件 |
|--------|----------|
| ① 裁剪构建 | `--no-default-features` 编译成功 + soak 600s 基线 ≤200MB |
| ② 分配器归因 | 三方案 A/B/默认对照，有显著差异则锁定最优分配器 |
| ③ M3 标定 | 找到嵌入式推荐档（延迟可接受 + 内存够用） |
| ④ S4b | total_budget_mb 默认值推荐档位 |

## 4. 风险

- 裁剪后功能缺失导致集成测试失败 → 按需逐个 feature 回填
- 分配器实验无显著差异 → 排除分配器因素，后续不再投入
- 内存差距仍然归因不到具体结构 → 降级为"已知代价"记录

## 5. 关联

- [[plan43]] M 线降观察（M1/M4/M5 只留记录）
- [[plan45]] S 线（S4b/c 待本战役结论）
- 嵌入式叙事锚点：v6 12GB 死亡 → v8 24h 469MB → 裁剪构建 ?
