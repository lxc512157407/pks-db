# R-Tree 空间索引实现计划（Point + Rect + R\*-Tree + STR）

> **状态**：✅ **已落地（2026-09-06 全量验证回填：原"调研完成待落地"标记过期）**——以 `crates/pks-spatial/src/rtree/`（mod/geom/insert/search/persist/types/build_str 7 文件）+ `rtree_plugin.rs`（RTreeIndexPlugin 插件，lib.rs 导出）形态实现；`spatial` feature optional 语义保真
> **优先级**：P1（六边形战士第六角补齐）
> **依赖**：无（纯新增，零回归风险）
> **目标**：为 PKS-DB 补齐空间查询能力，让百万级 Point/Rect 数据支持高效窗口查询、包含查询、空间 KNN

---

## 0. 摘要（TL;DR）

- **变体选择**：R\*-Tree（动态插入）+ STR 批量加载（列存场景首选）。2025 年底最新顶会横评（arXiv:2512.11161）证实：先进 R-Tree 变体在磁盘/生产场景综合最优，学习索引（LISA/Flood）未能在生产场景取胜。
- **形态**：以**插件形式**实现，走升级后的 `IndexPlugin` trait。支持双模式：① 显式二级索引（用户 `CREATE INDEX ... USING RTREE`）；② 自适应内存加速（优化器在 spatial join 时自动构建，参考 DuckDB 1.3.0 2025-05 的 `SPATIAL_JOIN` 算子）。
- **存储**：独立二级索引段，节点按行式定长记录紧凑排布（MBR 用 4×f32，不拆 4 列）；叶子只存 `(MBR, rowid)`，精确几何仍在主列存 `TypedColumn::Point/Rect`。
- **维度边界**：只做 2D（lng/lat），预留 3D。高维（≥10）留给 HNSW。
- **类型层零改动**：`ColumnValue::Point(f64,f64)` / `Rect(f64,f64,f64,f64)` / `TypedColumn::Point(Vec<[f64;2]>)` / `Rect(Vec<[f64;4]>)` 已就绪。

---

## 1. 背景与动机

### 1.1 为什么需要 R-Tree

PKS-DB 已有索引栈：ART（一维精确）、ZoneMap（一维范围）、BloomFilter（存在性）、BM25（全文）、HNSW（高维向量）。**唯独空间查询是空白**：

| 查询 | 现状 | 问题 |
|------|------|------|
| `WHERE location && bbox` | 全表扫描 + ZoneMap 独立剪枝 | 经纬度 ZoneMap 各自独立，命中率极差 |
| `ORDER BY location <-> point LIMIT 5` | 无解 | HNSW 是高维近似 KNN，不适合 2D 精确空间 |
| `WHERE ST_Contains(geom, point)` | 无解 | 无空间谓词 |

### 1.2 B-Tree / ART 为什么解决不了

B-Tree 是**一维**索引，依赖全序关系。经纬度是两个独立维度，不存在全序——"哪个点更大"无法回答。ZoneMap 只能各自独立剪枝，无法联合过滤。R-Tree 的 MBR（最小外包矩形）是**多维联合判断**，能真正剪掉不在查询区域的整棵子树。

### 1.3 顶会证据（2025-2026）

| 论文 | 年份 | 关键结论 |
|------|------|---------|
| Benchmarking RL-Enhanced Spatial Indices (arXiv:2512.11161) | 2025-12 | 12 个空间索引横评：先进 R-Tree 变体（R\*/STR）在磁盘场景综合最优；学习索引（LISA/Flood）构建成本高且未胜出 |
| How good are multi-dimensional learned indexes? (VLDB J.) | 2025 | 学习多维索引只在窄场景（内存+静态）赢，落地受限 |
| DuckDB SPATIAL_JOIN (v1.3.0) | 2025-05 | 工业界用自适应内存 R-Tree 加速 spatial join：1800s → 30s |
| HR-Tree (COCOON) | 2024 | PMem-DRAM 混合写优化 R-Tree，未来持久化演进方向 |
| R\*-Tree (Beckmann, SIGMOD) | 1990 | 经典：overlap 启发式 + 强制 reinsert，查询 I/O 比 R-Tree 降 20-50% |
| STR (Leutenegger) | 1997 | 批量打包 O(N log N)，构建比逐条插入快 10× |

---

## 2. 架构决策（6 条）

| # | 决策 | 理由 |
|---|------|------|
| 1 | **变体**：R\*-Tree（动态）+ STR（批量） | 2025 横评确认；DuckDB 同款策略 |
| 2 | **存储**：独立二级索引段，行式定长节点 | 不污染主列存；节点局部性好；DuckDB/SQLite/Boost 共识 |
| 3 | **维度**：2D 为主，预留 3D 接口 | X-Tree 1996 证实 ≥5 维 MBR 重叠 90% 退化 |
| 4 | **节点容量**：max=128，min=0.4×max | DuckDB 默认值 |
| 5 | **查询范式**：两段式 `&&` 粗筛 + `ST_*` 精筛 | PostGIS 经典范式 |
| 6 | **并发**：MVP 索引级写锁；后期 CoW+MVCC | 列存天然多版本优势 |

---

## 3. 模块组织

新建 `src/storage/rtree/` 目录，模仿现有 `src/storage/vector/hnsw/` 的组织：

```
src/storage/rtree/
├── mod.rs              # 模块声明 + 公开导出
├── geom.rs             # 几何原语（Mbr + 相交/包含/距离）
├── types.rs            # RTreeConfig / RTreeIndex / RTreeNode / Entry
├── build_str.rs        # STR 批量加载算法
├── insert.rs           # R* 动态插入 + ChooseSubtree + Split + CondenseTree
├── search.rs           # 窗口查询 + 包含查询 + KNN best-first
├── persist.rs          # .pksr 二进制持久化
└── tests.rs            # 单元测试
```

**命名规范**：遵循铁律 25，插件名 `index:pks.rtree`。

---

## 4. 数据结构设计

### 4.1 几何原语层（`geom.rs`）

```rust
/// 最小外包矩形，紧凑 4×f32（16 字节）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mbr {
    pub min: [f32; 2],   // [xmin, ymin]
    pub max: [f32; 2],   // [xmax, ymax]
}

impl Mbr {
    /// 从 Point(f64, f64) 构造（点的 MBR 退化为点）
    pub fn from_point(p: [f64; 2]) -> Self;

    /// 从 Rect(xmin, ymin, xmax, ymax) 构造
    /// 关键：lower 向下取整、upper 向上取整（SQLite 套路，保证相交查询零漏报）
    pub fn from_rect(r: [f64; 4]) -> Self;

    /// 两 MBR 是否相交（4 次比较）
    pub fn intersects(&self, other: &Mbr) -> bool;

    /// self 是否包含 other（4 次比较）
    pub fn contains(&self, other: &Mbr) -> bool;

    /// 合并两 MBR（取外并）
    pub fn union(&self, other: &Mbr) -> Mbr;

    /// 面积
    #[inline]
    pub fn area(&self) -> f32 {
        (self.max[0] - self.min[0]) * (self.max[1] - self.min[1])
    }

    /// 面积增量（插入 other 后面积涨多少）— R* ChooseSubtree 关键
    #[inline]
    pub fn enlargement(&self, other: &Mbr) -> f32 {
        self.union(other).area() - self.area()
    }

    /// overlap enlargement — R* 非叶节点选择关键
    pub fn overlap_enlargement(&self, other: &Mbr, siblings: &[Mbr]) -> f32;

    /// 点到 MBR 最短距离平方（KNN best-first 用，避免 sqrt）
    /// 点在 MBR 内则返回 0
    #[inline]
    pub fn mindist_sq(&self, p: [f32; 2]) -> f32 {
        let dx = p[0].max(self.min[0] - p[0]).max(p[0] - self.max[0]);
        let dy = p[1].max(self.min[1] - p[1]).max(p[1] - self.max[1]);
        dx * dx + dy * dy
    }

    /// MBR 周长（R* Split 选轴用）
    #[inline]
    pub fn margin(&self) -> f32 {
        2.0 * ((self.max[0] - self.min[0]) + (self.max[1] - self.min[1]))
    }
}
```

### 4.2 核心结构（`types.rs`，模仿 HNSW 范式）

```rust
use crate::storage::rtree::geom::Mbr;

/// 外部行 ID（对应主列存的 rowid）
pub type RowId = u64;
/// 内部节点 ID
pub(crate) type NodeId = u32;

/// Split 策略（可插拔，仿 Boost）
#[derive(Clone, Copy, Debug)]
pub enum SplitStrategy {
    /// R* 算法：overlap 启发式 + 强制 reinsert + axis-choose
    RStar,
    /// STR 批量打包（只用于 build，不用于动态插入）
    Str,
}

/// R-Tree 配置
#[derive(Clone, Debug)]
pub struct RTreeConfig {
    /// 每节点最大条目数（默认 128）
    pub max_entries: usize,
    /// 每节点最小条目数（默认 51 = 0.4 * 128）
    pub min_entries: usize,
    /// 强制 reinsert 比例（R* 默认 0.3）
    pub reinsert_p: f32,
    /// Split 策略
    pub strategy: SplitStrategy,
    /// 维度（当前固定 2，预留 3）
    pub dims: u8,
}

impl Default for RTreeConfig {
    fn default() -> Self {
        Self {
            max_entries: 128,
            min_entries: 51,
            reinsert_p: 0.3,
            strategy: SplitStrategy::RStar,
            dims: 2,
        }
    }
}

/// 节点条目
#[derive(Clone, Debug)]
pub struct Entry {
    pub mbr: Mbr,
    pub child: Child,
}

#[derive(Clone, Debug)]
pub enum Child {
    /// 叶子：指向主列存行
    Leaf(RowId),
    /// 内部：指向子节点
    Internal(NodeId),
}

/// 定长节点（序列化友好）
#[derive(Clone, Debug)]
pub struct RTreeNode {
    /// 0 = 叶子层
    pub level: u32,
    /// 条目数组，容量 [min_entries, max_entries]
    pub entries: Vec<Entry>,
}

/// R-Tree 索引主体
pub struct RTreeIndex {
    /// 所有节点（free_list 复用空位，仿 HNSW）
    pub(crate) nodes: Vec<Option<RTreeNode>>,
    /// 根节点 ID
    pub(crate) root: Option<NodeId>,
    /// 配置
    pub(crate) config: RTreeConfig,
    /// 空节点回收列表
    pub(crate) free_list: Vec<NodeId>,
    /// 惰性删除墓碑（仿 HNSW tombstoned_nodes）
    pub(crate) tombstoned: HashSet<RowId>,
    /// 树高
    pub(crate) height: usize,
    /// 条目总数
    pub(crate) count: usize,
}
```

### 4.3 核心 API

```rust
impl RTreeIndex {
    // —— 构建 ——
    pub fn new(config: RTreeConfig) -> Self;

    /// STR 批量加载（列存首选，O(N log N)）
    /// 算法：按 center.x 排序切片 → 每 slice 按 center.y 排序打包叶子 → 递归向上
    pub fn build_str(items: &[(RowId, Mbr)], config: RTreeConfig) -> Self;

    /// R* 单条动态插入（含 ChooseSubtree + 强制 Reinsert + Split）
    pub fn insert(&mut self, id: RowId, mbr: Mbr);

    /// 删除（墓碑标记 + 周期性 CondenseTree）
    pub fn delete(&mut self, id: RowId);

    // —— 查询 ——
    /// 窗口查询（DFS，仅深入相交子树）— 对应 geom && bbox
    pub fn search_window(&self, query: &Mbr) -> Vec<RowId>;

    /// 包含查询（点是否落入某对象 MBR）
    pub fn search_contains(&self, p: [f32; 2]) -> Vec<RowId>;

    /// KNN：best-first 优先队列（MINDIST 剪枝，Roussopoulos 1995）
    /// 对应 ORDER BY geom <-> point LIMIT k
    pub fn search_knn(&self, p: [f32; 2], k: usize) -> Vec<(RowId, f64)>;

    /// 半径查询 — 对应 ST_DWithin
    pub fn search_radius(&self, p: [f32; 2], r: f64) -> Vec<(RowId, f64)>;

    // —— 持久化 ——
    pub fn save(&self, path: &std::path::Path) -> crate::error::PksResult<()>;
    pub fn load(path: &std::path::Path) -> crate::error::PksResult<Self>;

    // —— 统计 ——
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn height(&self) -> usize;
}
```

---

## 5. 核心算法实现要点

### 5.1 STR 批量加载（`build_str.rs`）

```
BuildSTR(items, M):
  N = items.len()
  sort items by center.x
  S = ceil(sqrt(N / M))     // 垂直 slice 数
  split into S vertical slices (等分)
  for each slice:
      sort slice by center.y
      pack into leaf nodes (每 M 个一个叶子)
  // 现在得到一层叶子，对它们的 MBR 递归打包上层
  return pack_upper(leaf_mbrs, M) until 1 root
```

- **O(N log N)**，构建比逐条 R\* 插入快 10×
- 生成的树重叠最小、节点紧凑
- **MVP 必须实现**（列存批量导入场景刚需）

### 5.2 R\* 动态插入（`insert.rs`）

三步流程：

1. **ChooseSubtree**：从根递归选下沉路径
   - 叶子层：选 `enlargement` 最小的（相同则选面积最小的）
   - 非叶层：选 `overlap_enlargement` 最小的（相同则看面积）

2. **插入到叶子**，若超容量：
   - **首次溢出**：取距中心最远的 `p = 0.3 * M` 个条目，**从根重新插入**（强制 Reinsert，每层只触发一次防死循环）
   - **二次溢出**：真正 Split

3. **Split（R\* axis-choose）**：
   - 对每个维度，把条目按 lower/upper 排序
   - 枚举 M-2m+2 种切分，计算每种 margin
   - 选 **margin 总和最小**的轴（让节点方正紧凑）
   - 在选定轴上选 **overlap 最小**（相同则面积最小）的切分点

4. **AdjustTree**：自底向上调整祖先 MBR，分裂向上传播

### 5.3 删除（CondenseTree）

- 软删除：标记墓碑（仿 HNSW），查询时跳过
- 周期性物理压缩：墓碑比例 > 阈值时触发 CondenseTree
  - 条目数 < min 的节点被驱逐，条目从根重新插入

### 5.4 窗口查询（`search.rs`）

```rust
fn search_window(&self, query: &Mbr) -> Vec<RowId> {
    let mut result = Vec::new();
    let mut stack = vec![self.root.unwrap()];
    while let Some(node_id) = stack.pop() {
        let node = &self.nodes[node_id as usize].as_ref();
        for entry in &node.entries {
            if entry.mbr.intersects(query) {
                match &entry.child {
                    Child::Leaf(id) => {
                        if !self.tombstoned.contains(id) {
                            result.push(*id);
                        }
                    }
                    Child::Internal(child_id) => stack.push(*child_id),
                }
            }
        }
    }
    result
}
```

### 5.5 KNN best-first（Roussopoulos 1995 BAB 算法）

```rust
use std::collections::BinaryHeap;
use std::cmp::Reverse;

fn search_knn(&self, p: [f32; 2], k: usize) -> Vec<(RowId, f64)> {
    // 最小堆，按 MINDIST 升序
    let mut heap = BinaryHeap::new();
    heap.push(Reverse((OrderedFloat(0.0), NodeOrLeaf::Node(self.root.unwrap()))));

    let mut result = Vec::with_capacity(k);
    while result.len() < k {
        let Reverse((dist, item)) = heap.pop().unwrap();
        match item {
            NodeOrLeaf::Node(node_id) => {
                let node = &self.nodes[node_id as usize];
                for entry in &node.entries {
                    let child_dist = entry.mbr.mindist_sq(p) as f64;
                    match &entry.child {
                        Child::Leaf(id) if !self.tombstoned.contains(id) => {
                            heap.push(Reverse((OrderedFloat(child_dist), NodeOrLeaf::Leaf(*id))));
                        }
                        Child::Internal(child_id) => {
                            heap.push(Reverse((OrderedFloat(child_dist), NodeOrLeaf::Node(*child_id))));
                        }
                        _ => {}
                    }
                }
            }
            NodeOrLeaf::Leaf(id) => {
                // 叶子 MINDIST = 精确距离（点的 MBR 就是点本身）
                result.push((id, dist.into_inner()));
            }
        }
    }
    result
}
```

**与 HNSW 共享 KNN 框架**：两者都是"优先队列 + 距离下界剪枝"。R-Tree 有解析下界（MINDIST），剪枝比 HNSW 启发式更强 → 精确 KNN。

---

## 6. 插件化设计

### 6.1 升级 `IndexPlugin` trait

**文件**：`src/plugin/index.rs`

当前 trait 只能声明名字（空壳）。升级为有能力接口：

```rust
use crate::error::PksResult;
use crate::storage::columnar_store::TypedColumn;
use std::any::Any;

/// 索引能力声明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexCapability {
    Build,         // 支持构建
    Search,        // 支持查询
    Knn,           // 支持最近邻
    Persist,       // 支持持久化
    StreamingUpd,  // 支持流式增删
}

/// 索引查询统一入参（tagged union，各插件按需解析）
pub struct IndexQuery<'a> {
    pub column: &'a TypedColumn,
    pub query_mbr: Option<[f64; 4]>,    // R-Tree 窗口查询
    pub query_point: Option<[f64; 2]>,  // R-Tree KNN / 包含
    pub top_k: Option<usize>,
    pub radius: Option<f64>,
    pub row_ids: Option<&'a [u64]>,     // 预过滤候选集（列存下推）
}

/// 索引命中结果
pub struct IndexHit {
    pub row_id: u64,
    pub score: Option<f64>,
}

/// 升级后的索引插件接口（trait object 安全）
pub trait IndexPlugin: Plugin {
    fn index_type(&self) -> &str;
    fn capabilities(&self) -> &'static [IndexCapability];
    fn supported_column_types(&self) -> &'static [&'static str];

    /// 批量构建（返回类型擦除的索引实例）
    fn build(
        &self,
        column: &TypedColumn,
        row_ids: &[u64],
    ) -> PksResult<Box<dyn Any + Send + Sync>>;

    /// 瞬态构建（自适应加速用，纯内存，查询完即弃）⭐ DuckDB 2025 双模式
    fn build_transient(
        &self,
        mbrs: &[crate::storage::rtree::geom::Mbr],
        row_ids: &[u64],
    ) -> PksResult<Box<dyn Any + Send + Sync>>;

    fn search(
        &self,
        index: &dyn Any,
        query: &IndexQuery<'_>,
    ) -> PksResult<Vec<IndexHit>>;

    fn persist(&self, index: &dyn Any, path: &std::path::Path) -> PksResult<()>;
    fn load(&self, path: &std::path::Path) -> PksResult<Box<dyn Any + Send + Sync>>;
}
```

**设计要点**：
- `Box<dyn Any>` 类型擦除——R-Tree 返回 `Box<RTreeIndex>`，HNSW 返回 `Box<HnswIndex>`，插件自己 downcast
- `IndexQuery` 是 tagged union，避免每种索引定义独立查询方法
- 全 `&self`/`&dyn Any`，trait object 安全

### 6.2 `Plugin` trait 加向下转型钩子

**文件**：`src/plugin/registry.rs`

仿 `as_storage_engine()` / `as_embedding_plugin()`，加一个：

```rust
impl Plugin {
    // ... 现有方法 ...

    fn as_index_plugin(&self) -> Option<&dyn crate::plugin::IndexPlugin> {
        None
    }
}
```

### 6.3 R-Tree 插件实现

**文件**：`src/plugin/index_impl/rtree.rs`（新建 `index_impl/` 目录）

```rust
pub struct RTreeIndexPlugin {
    config: RTreeConfig,
}

impl RTreeIndexPlugin {
    pub fn new(config: RTreeConfig) -> Self { Self { config } }
    pub fn new_default() -> Self { Self::new(RTreeConfig::default()) }
}

impl Plugin for RTreeIndexPlugin {
    fn name(&self) -> &str { "index:pks.rtree" }
    fn version(&self) -> (u32, u32, u32) { (0, 1, 0) }
    fn category(&self) -> PluginCategory { PluginCategory::Index }
    fn as_index_plugin(&self) -> Option<&dyn IndexPlugin> { Some(self) }
}

impl IndexPlugin for RTreeIndexPlugin {
    fn index_type(&self) -> &str { "rtree" }
    fn capabilities(&self) -> &'static [IndexCapability] {
        &[Build, Search, Knn, Persist]
    }
    fn supported_column_types(&self) -> &'static [&'static str] { &["point", "rect"] }

    fn build(&self, column: &TypedColumn, row_ids: &[u64]) -> PksResult<Box<dyn Any + Send + Sync>> {
        let items = extract_mbrs(column, row_ids)?;
        let tree = RTreeIndex::build_str(&items, self.config.clone());
        Ok(Box::new(tree))
    }

    fn build_transient(&self, mbrs: &[Mbr], row_ids: &[u64]) -> PksResult<Box<dyn Any + Send + Sync>> {
        let items: Vec<_> = mbrs.iter().zip(row_ids).map(|(m, id)| (*id, *m)).collect();
        Ok(Box::new(RTreeIndex::build_str(&items, self.config.clone())))
    }

    fn search(&self, index: &dyn Any, query: &IndexQuery<'_>) -> PksResult<Vec<IndexHit>> {
        let tree = index.downcast_ref::<RTreeIndex>()
            .ok_or_else(|| pks_err!("索引类型不匹配，期望 RTreeIndex"))?;
        let hits = if let Some(mbr) = query.query_mbr {
            tree.search_window(&Mbr::from_rect(mbr))?
        } else if let Some(p) = query.query_point {
            if let Some(k) = query.top_k {
                tree.search_knn(p, k)?
            } else {
                tree.search_contains(p)?
            }
        } else { Vec::new() };
        Ok(hits.into_iter().map(|(id, score)| IndexHit { row_id: id, score }).collect())
    }

    fn persist(&self, index: &dyn Any, path: &std::path::Path) -> PksResult<()> {
        index.downcast_ref::<RTreeIndex>()
            .ok_or_else(|| pks_err!("类型不匹配"))?
            .save(path)
    }

    fn load(&self, path: &std::path::Path) -> PksResult<Box<dyn Any + Send + Sync>> {
        Ok(Box::new(RTreeIndex::load(path)?))
    }
}
```

### 6.4 辅助函数：从 TypedColumn 提取 MBR

```rust
fn extract_mbrs(column: &TypedColumn, row_ids: &[u64]) -> PksResult<Vec<(RowId, Mbr)>> {
    match column {
        TypedColumn::Point(pts) => {
            Ok(pts.iter().zip(row_ids)
                .map(|(p, id)| (*id, Mbr::from_point(*p)))
                .collect())
        }
        TypedColumn::Rect(rects) => {
            Ok(rects.iter().zip(row_ids)
                .map(|(r, id)| (*id, Mbr::from_rect(*r)))
                .collect())
        }
        _ => Err(pks_err!("R-Tree 仅支持 Point/Rect 列，实际为 {:?}", column.column_type())),
    }
}
```

---

## 7. 持久化格式（`.pksr`）

**文件**：`src/storage/rtree/persist.rs`

仿 `src/storage/vector/persist.rs` 的 `.pksv` 格式：

```
[4] magic "PKSR" (0x50 0x4B 0x53 0x52)
[4] version u32 LE (当前 = 1)
[4] dims u8 + padding[3]
[4] max_entries u32 LE
[4] min_entries u32 LE
[4] root_node_id u32 LE
[4] height u32 LE
[8] count u64 LE

// 节点段
[4] num_nodes u32 LE
// 每个节点：
  [4] node_id u32 LE
  [4] level u32 LE
  [4] num_entries u32 LE
  // 每个条目（紧凑定长）：
    [16] MBR (min[2] f32 + max[2] f32)
    [1] child_type (0=Leaf, 1=Internal)
    [8] child_id u64 LE  // Leaf=rowid, Internal=node_id

// 墓碑段
[8] num_tombstoned u64 LE
[8*num_tombstoned] row_id u64 LE
```

**存储位置**：`{data_dir}/rtrees/{table}__{field}.pksr`（仿 vectors 目录）。

---

## 8. 各层接入点清单

| # | 文件 | 改动 |
|---|------|------|
| 1 | `src/storage/rtree/`（新建） | 7 个文件：mod/geom/types/build_str/insert/search/persist |
| 2 | `src/storage/mod.rs` | 导出 `pub mod rtree;` |
| 3 | `src/plugin/index.rs` | 升级 `IndexPlugin` trait（加能力接口） |
| 4 | `src/plugin/index_impl/rtree.rs`（新建） | `RTreeIndexPlugin` 实现 |
| 5 | `src/plugin/mod.rs` | 导出 `pub mod index_impl;` + `pub use index_impl::rtree::RTreeIndexPlugin;` |
| 6 | `src/plugin/registry.rs` | `Plugin` trait 加 `as_index_plugin()` 钩子；`with_defaults()` 注册 RTreeIndexPlugin |
| 7 | `src/executor/state.rs` | 加 `index_plugins: RwLock<HashMap<String, Arc<dyn IndexPlugin>>>` + `built_indices: RwLock<HashMap<String, Box<dyn Any + Send + Sync>>>` |
| 8 | `src/executor/spatial_ops/`（新建） | `index_ops.rs`（自动建索引）+ `search_ops.rs`（查询执行） |
| 9 | `src/executor/dispatch.rs` | 加 `SpatialSearch` / `SpatialKnn` 分发分支 |
| 10 | `src/storage/learned_index.rs` | `IndexType` 加 `RTreeSpatial` 变体 |
| 11 | `src/protocol/filter.rs` | `FilterOp` 加 `Within(Value)` / `Intersects(Value)` / `Near(Value, f64)` |
| 12 | `src/engine/rtree_persist.rs`（新建） | 仿 `vector_persist.rs`，封装 `.pksr` 读写 |

---

## 9. DSQP 协议扩展

### 9.1 新增 FilterOp（`src/protocol/filter.rs`）

```rust
pub enum FilterOp {
    // ... 现有 ...
    /// 空间包含：geom 包含给定 point/bbox
    Within(Value),
    /// 空间相交：geom 与给定 bbox 相交
    Intersects(Value),
    /// 空间近邻：geom 在 point 的 radius 范围内
    Near(Value, f64),
}
```

### 9.2 新增 DsqpOperation（`src/protocol/operation.rs`）

```rust
declare_dsqp_operations! {
    // ... 现有 ...
    SpatialSearch,      // 窗口/包含查询
    SpatialKnn,         // 空间 KNN
    SpatialJoin,        // 空间连接（P4 阶段）
}
```

### 9.3 查询示例（DSQP JSON）

```json
{
  "operation": "SpatialSearch",
  "table": "pois",
  "filters": {
    "location": {"op": "intersects", "bbox": [116.3, 39.8, 116.5, 40.0]}
  }
}
```

```json
{
  "operation": "SpatialKnn",
  "table": "pois",
  "data": {"point": [116.4, 39.9]},
  "top_k": 5,
  "filters": {"type": "加油站"}
}
```

### 9.4 SQL 兼容层（`src/sql_compat/`）

支持 PostGIS 风格语法：

```sql
-- 窗口查询
SELECT * FROM pois WHERE location && ST_MakeEnvelope(116.3, 39.8, 116.5, 40.0);

-- KNN
SELECT name, location <-> ST_MakePoint(116.4, 39.9) AS dist
FROM pois WHERE type='加油站'
ORDER BY dist LIMIT 5;

-- 包含
SELECT name FROM districts WHERE ST_Contains(boundary, ST_MakePoint(116.4, 39.9));

-- 半径
SELECT * FROM pois WHERE ST_DWithin(location, ST_MakePoint(116.4, 39.9), 5000);
```

---

## 10. 分阶段实现路线

### P0：MVP（只读空间过滤）— 预计 2-3 天

**目标**：让 Point/Rect 列能建索引、能跑窗口查询。

| 任务 | 文件 | 验收 |
|------|------|------|
| 几何原语 Mbr + 6 个方法 | `rtree/geom.rs` | 单元测试覆盖所有方法 |
| RTreeConfig / RTreeNode / RTreeIndex 结构 | `rtree/types.rs` | 编译通过 |
| STR 批量加载 | `rtree/build_str.rs` | 10 万点构建 < 1s |
| 窗口查询 search_window | `rtree/search.rs` | 百万点窗口查询 < 10ms |
| 升级 IndexPlugin trait | `plugin/index.rs` | 编译通过，现有 HNSW 不受影响（向下兼容） |
| RTreeIndexPlugin 实现 | `plugin/index_impl/rtree.rs` | 插件注册成功 |
| executor 接入 | `executor/state.rs` + `spatial_ops/` | DSQP SpatialSearch 跑通 |

**验收场景**：
```rust
// 插入 100 万随机点 → 建索引 → 窗口查询
let tree = RTreeIndex::build_str(&items, RTreeConfig::default());
let hits = tree.search_window(&query_mbr);
assert!(hits.len() > 0);
// 性能：构建 < 1s，查询 < 10ms
```

### P1：动态更新 + 持久化 — 预计 2-3 天

| 任务 | 验收 |
|------|------|
| R\* 动态插入（ChooseSubtree + Split） | 增删后查询正确 |
| 删除（墓碑 + CondenseTree） | 删除后查询正确 |
| `.pksr` 持久化 | 重启后可加载 |
| 索引级写锁 | 并发读不阻塞，写独占 |

### P2：KNN + 空间算子 — 预计 2 天

| 任务 | 验收 |
|------|------|
| best-first KNN（MINDIST 优先队列） | KNN 正确性对齐 Boost R\* |
| `<->` 操作符 | SQL `ORDER BY ... LIMIT k` 跑通 |
| `ST_Contains/Within/Intersects/DWithin` | PostGIS 风格 SQL 跑通 |
| 与 HNSW 共享 KnnRunner 抽象 | 接口统一（可选） |

### P3：自适应加速 + 空间 Join — 预计 3 天

| 任务 | 验收 |
|------|------|
| `build_transient` 瞬态构建 | 优化器自动调用 |
| `SPATIAL_JOIN` 算子 | DuckDB 式 1800s → 30s 量级加速 |
| MBR 预过滤 piecewise merge join | 两表 join 性能提升 |

### P4：并发优化 — 预计 3 天

| 任务 | 验收 |
|------|------|
| CoW 节点路径 + MVCC 读 | 多写多读无幻读 |
| 页级锁 + 谓词锁 | 对齐 PostgreSQL GiST |

---

## 11. 测试策略

### 11.1 单元测试

| 模块 | 测试点 |
|------|--------|
| `geom.rs` | Mbr 所有方法的边界条件（空 MBR、点 MBR、不相交、包含、相切） |
| `build_str.rs` | 不同 N/M 的构建正确性；树高正确；节点容量合法 |
| `insert.rs` | R\* 插入后树结构合法（m ≤ entries ≤ M）；强制 reinsert 触发 |
| `search.rs` | 窗口查询 recall=100%；KNN 对比暴力扫描；半径查询 |
| `persist.rs` | save → load 往返一致 |

### 11.2 集成测试

```rust
// 端到端：插入数据 → 建索引 → DSQP 查询
#[test]
fn test_spatial_search_e2e() {
    let db = PksDb::open_memory();
    db.execute("CREATE TABLE pois (id INT, location POINT, type TEXT)");
    // 插入 10 万点
    for i in 0..100_000 { ... }
    // 建索引
    db.execute("CREATE INDEX idx_loc ON pois USING RTREE (location)");
    // 窗口查询
    let resp = db.execute(r#"{"operation":"SpatialSearch","table":"pois",
        "filters":{"location":{"op":"intersects","bbox":[116.3,39.8,116.5,40.0]}}}"#);
    assert!(resp.rows.len() > 0);
}
```

### 11.3 性能基准

| 场景 | 数据规模 | 目标 |
|------|---------|------|
| STR 构建 | 100 万点 | < 1s |
| 窗口查询 | 100 万点 | < 10ms (P99) |
| KNN (k=10) | 100 万点 | < 5ms (P99) |
| 空间 Join | 100 万 × 1 万 | < 30s |

---

## 12. 关键引用

### 论文

1. Guttman, A. *R-Trees: A Dynamic Index Structure for Spatial Searching*. SIGMOD 1984.
2. Beckmann, N. et al. *The R\*-Tree: An Efficient and Robust Access Method*. SIGMOD 1990.
3. Leutenegger, S.T. et al. *STR: A Simple and Efficient Algorithm for R-Tree Packing*. 1997.
4. Roussopoulos, N. et al. *Nearest Neighbor Queries*. SIGMOD 1995. (BAB / MINDIST)
5. Berchtold, S. et al. *The X-Tree: An Index Structure for High-Dimensional Data*. VLDB 1996. (维度灾难)
6. Liu, G. et al. *Benchmarking RL-Enhanced Spatial Indices*. arXiv:2512.11161, 2025-12.
7. Liu, Q. et al. *How good are multi-dimensional learned indexes?* VLDB J. 2025.
8. Zhang, R. et al. *HR-Tree: A Hybrid PMem-DRAM and Write-Optimized R-Tree*. COCOON 2024.

### 工业实现

- DuckDB Spatial R-Tree: https://duckdb.org/docs/stable/core_extensions/spatial/r-tree_indexes.html
- DuckDB Spatial Joins (2025-08): https://duckdb.org/2025/08/08/spatial-joins
- SQLite R\*Tree Module: https://www.sqlite.org/rtree.html
- Boost.Geometry R-tree: https://www.boost.org/doc/libs/1_80_0/libs/geometry/doc/html/geometry/spatial_indexes/introduction.html
- PostGIS KNN `<->`: https://postgis.net/docs/manual-3.5/zh_Hans/geometry_distance_knn.html

---

## 13. 风险与对策

| 风险 | 对策 |
|------|------|
| R\* 插入复杂度高，实现易错 | MVP 先只做 STR 批量构建（只读），P1 再加动态插入 |
| IndexPlugin trait 升级影响 HNSW | 向下兼容：新方法加默认实现，HNSW 暂不迁移 |
| 浮点精度导致相交查询漏报 | lower 下取整 / upper 上取整（SQLite 套路） |
| 高维误用 | 类型层拒绝 >3 维；文档明确边界 |
| 并发插入难 | MVP 索引级粗粒度锁，P3 再优化 |

---

## 14. 与 KG-plan 的关系

本 Plan 补齐"六边形战士"的**空间角**（从 0 到 1）。
KG-plan 解决**图/KG 角**的散乱问题（从散到合）。
两者独立，可并行规划，但 **R-Tree 应先落地**（纯增量零风险）。
