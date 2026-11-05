# PKS-DB: 纯 Rust 多形态数据库

**简体中文 | [English](README.en.md)**

<p align="center">
  <strong>一套内核覆盖五种部署形态：嵌入式 / 传统 C/S / 分布式 / AI 原生 / 云原生</strong>
</p>

<p align="center">
  <strong>通用 OLTP × 强多模态：传统数据库能力与原生向量 / 全文 / 混合检索在同一个库内成立，同一份数据、零同步</strong>
</p>

> **定位口径**：只做向量、再外挂一个传统数据库，与 PG+pgvector 同构且更弱，不构成竞争力。PKS-DB 的目标是**只部署一个库**即可承接业务主数据 + 向量/全文混合查询；传统 OLTP 侧的现存差距是待补齐项，不是设计边界。详见 [通用 OLTP 路线决策评估](docs/design/oltp-track-decision-20261002.md) 与 [兼容性矩阵](docs/compatibility-matrix.md)。

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License">
  <img src="https://img.shields.io/badge/protocol-DSQP%20v1.6-green" alt="DSQP">
  <img src="https://img.shields.io/badge/storage-PaxBackend%20(PAX%20%E5%88%97%E5%AD%98)-purple" alt="PaxBackend">
  <img src="https://img.shields.io/badge/crypto-SM2%2FSM3%2FSM4%2FSM9%20%E5%9B%BD%E5%AF%86-red" alt="国密">
  <img src="https://img.shields.io/badge/consensus-Multi--Raft-cyan" alt="Multi-Raft">
  <img src="https://img.shields.io/crates/v/pks-db?color=blueviolet" alt="Version">
</p>

---

## 📖 目录

- [什么是 PKS-DB？](#什么是-pks-db)
- [五种部署形态](#五种部署形态)
- [三种生态直连](#三种生态直连)
- [核心特性](#核心特性)
- [插件优先架构](#插件优先架构)
- [快速开始](#快速开始)
- [编译时按需打包](#编译时按需打包)
- [CI/CD 质量保障](#cicd-质量保障)
- [项目结构](#项目结构)
- [文档](#文档)
- [License](#license)

---

## 什么是 PKS-DB？

PKS-DB 是**纯 Rust 多形态数据库**——一套内核覆盖五种部署形态。核心是**管道 + 横切面**架构：一条二进制处理管道 + 钩子挂载点，横切能力以插件形式挂在挂载点上。

### 核心定位

| 形态 | 场景 | 特点 |
|------|------|------|
| **嵌入式** | 进程内调用，零网络开销 | DSQP JSON 直译执行，无 SQL 注入风险 |
| **传统 C/S** | 客户端-服务器架构 | MCP Server，HTTP/SSE 协议 |
| **分布式** | Multi-Raft + 分片 | 强一致 + rack-aware + 自动分片分裂 |
| **AI 原生** | AI Agent 主存储 | 向量检索 + GraphRAG + AI 查询优化器 |
| **云原生** | 存算分离 | 对象存储（S3/OSS/MinIO）+ 冷热分层 + Serverless |

### 数据流

```
                    ┌──── 入口层（认证/访问记录）────┐
                    │                                │
   DSQP JSON ──────►│  ① 认证  ② 闸门  ③ WAL  ④ 攒批 │
   SQL (sqlparser) ►│                                │
                    └────────────┬───────────────────┘
                                 │
                    ┌────────────▼───────────────────┐
                    │     PaxBackend (PAX 列存)       │
                    │  bitcask L0 热区行缓冲          │
                    │  向量索引 HNSW/DiskANN          │
                    │  空间索引 R*-Tree               │
                    │  全文索引 BM25                  │
                    │  图存储 GraphStore + Cypher     │
                    └────────────────────────────────┘
```

---

## 五种部署形态

### 1. 嵌入式（默认）

```rust
use pks_db::{PksDb, DsqpRequest, DsqpOperation};
use serde_json::json;
use std::collections::HashMap;

let db = PksDb::open_memory()?;

// 插入
db.execute(&DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "users".into(),
    data: HashMap::from([
        ("name".into(), json!("Alice")),
        ("age".into(), json!(28)),
    ]),
    ..Default::default()
})?;

// 查询
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("users".into(), json!({"age": {"$gt": 25}}))]),
    fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
    ..Default::default()
})?;
```

### 2. 分布式（Multi-Raft）

```bash
# 3 节点集群，每节点 Multi-Raft per-shard 独立选举
cargo run -- --node-id 1 --raft-port 9001 --peers 2@localhost:9002,3@localhost:9003
```

- per-shard 独立选举 + Pre-Vote 防 disruptive server
- rack-aware 会话门 + 自动分片分裂
- GroupCommitWal（1ms 窗口可配）+ SM9 节点 Raft 认证

### 3. 国密信创

```bash
# crypto-gm feature 开启 SM2/SM3/SM4/SM9 全栈国密
cargo build --release --features crypto-gm
```

- SM2 签名/验签 + SM3 哈希链审计日志
- SM4-GCM 透明加密（列级/表级）
- SM9 用户会话认证 + 节点 Raft 认证

> 本节只展开三类代表形态；传统 C/S（MCP Server / HTTP+SSE）、AI 原生（向量检索 + GraphRAG）、云原生（S3/OSS/MinIO 存算分离 + 冷热分层）见上文形态表与核心特性。

---

## 三种生态直连（wire 协议兼容）+ Arrow Flight SQL

除原生 API 外，同一内核可通过三个生态的标准 wire 协议直连，现有客户端、ORM、BI 工具无需更换驱动；另有 Arrow Flight SQL（gRPC 流式 SQL over Arrow，ADBC/pandas/polars 直连，第四生态线）：

| 生态 | 实现 | 已支持（代码实况） | 明确边界 |
|---|---|---|---|
| PostgreSQL | `pks-pgwire` | simple + extended query（Parse/Bind/Execute，文本/二进制结果格式按 Bind 请求）、COPY 子协议（FROM STDIN 文本/CSV、TO STDOUT）、事务与保存点、pg_catalog / information_schema 网关、cleartext 或 SCRAM-SHA-256 认证、TLS（`pg-wire-tls` feature，BATCH-133 起支持客户端证书：client_ca 链校验 + Required 闸门 + 指纹身份映射）、多用户凭证表（`users`：按登录名取口令 + RBAC 角色/租户 → Principal 注入执行面） | 无运行时用户管理 DDL（静态配置表，CREATE USER 属 RBAC 管理面）；无证书吊销（OCSP/CRL）；参数类型按比较语境推断（字符串列 + 非字面量对端可能申报 INT8） |
| MySQL | `pks-mywire` | COM_QUERY 文本协议、COM_STMT_PREPARE/EXECUTE/CLOSE/RESET/SEND_LONG_DATA（AST 层类型化参数替换 + EXECUTE 二进制结果行：列定义按 Arrow 类型声明具体类型码，行值按声明类型编码——数值定长小端/DATETIME 变长/字符串 lenenc，无符号列带 UNSIGNED_FLAG）、mysql_native_password + caching_sha2 认证（fast proof + full path 的 TLS 通道变体，BATCH-127）、TLS（`tls` feature，按配置宣告 CLIENT_SSL，SSLRequest 升级） | 单凭证；caching_sha2 full path 仅 TLS 通道变体（加密通道内明文口令，fail-closed 非 TLS；RSA-OAEP 裸通道不做）；二进制结果行列类型按 Arrow schema 映射（Arrow 无对应码的类型兜底 VAR_STRING） |
| Redis | `pks-resp` | RESP2 + RESP3（HELLO 切换，Map/Set/Double/Boolean/Nil/Verbatim/BigNumber 专属帧，RESP2 官方降级）、135 命令面（BATCH-129~132 解锁：Bitmap 5 / HyperLogLog 3 / BLPOP·BRPOP / WATCH·UNWATCH CAS；P1-G +5：SAVE/BGSAVE/LASTSAVE/DUMP/RESTORE）、`maxmemory` + 八种淘汰策略（超限整 key 淘汰，noeviction 回 OOM）、差分对拍真 Redis 8.10.2 | 不做 cluster / Lua；HLL 无稀疏编码（恒稠密 12292B/key）；BLPOP 多等待者唤醒顺序不保证 FIFO；WATCH 为乐观 CAS（check-then-act 窗口见 `watch.rs`）；淘汰 LRU/LFU 为真实 per-key 统计（BATCH-126：跨连接共享访问时钟/频率；LFU 计数不衰减、时钟为毫秒戳）；SAVE/BGSAVE 统一同步 flush（bitcask journal 模型下前后台等价）；DUMP/RESTORE 为内部格式（跨 PKS-DB 实例迁移，非 RDB 互转） |
| Arrow Flight SQL | `pks-flight` | gRPC 流式 SQL（`flight-sql` feature）：execute → FlightInfo（schema + ticket）→ do_get → RecordBatch IPC 流（引擎原生 Arrow 出口，无行协议/JSON 转换）；Bearer token 鉴权（ADBC/JDBC driver 均支持）；bin `pks-flight-server`（默认 127.0.0.1:50051） | 只读查询面；prepared statement / Substrait / do_put 写入不做（写入通道三线协议已覆盖）；目录浏览走 information_schema 查询（`SELECT * FROM information_schema.tables`）；TLS 后置 |

> 口径说明：wire 兼容解决的是"接入"，不改变 SQL 语义面——PostgreSQL 客户端的语义边界仍以 pg-regress 账本为准；认证与 TLS 是生产部署的前置项。

---

## 核心特性

| 特性 | 说明 |
|---|---|
| **五种部署形态** | 嵌入式 / C/S / 分布式 / AI 原生 / 云原生，一套内核 |
| **DSQP 协议** | 声明式 JSON 查询协议：75 个操作驱动 60+ 底层引擎，零 SQL 注入风险 |
| **PaxBackend 列存** | PAX 格式列存 + bitcask L0 热区行缓冲 |
| **Multi-Raft 分布式** | per-shard 独立选举 + 自动分片分裂 + gRPC 全链路 |
| **国密全栈** | SM2/SM3/SM4/SM9（crypto-gm feature 按需打包） |
| **插件优先架构** | PksHook 14 挂载点（写路径 11 + 读路径 3），横切能力全部做成插件 |
| **空间索引** | R*-Tree 动态插入/删除 + .pksr 持久化 + KNN/窗口/半径查询 |
| **图查询** | Cypher 子集（MATCH/WHERE/变长路径）+ GraphRAG |
| **向量检索** | HNSW + DiskANN + GPU 加速 + BM25 全文 |
| **PITR** | DataFusion 原生 `FOR SYSTEM_TIME AS OF` |
| **AI 原生** | observe/subscribe/call AI Agent 专用操作 |
| **OCC 事务** | 显式事务写缓冲 + 快照隔离 + 崩溃恢复 |

---

## 插件优先架构

PKS-DB 的核心设计理念：**任何横切能力（权限/审计/加密/脱敏/CDC/监控/RLS…）默认做成 `PksHook` 插件，挂到挂载点上，而不是写进主路径。**

```
        ┌───────────── 钩子管道 ─────────────┐
        │                                     │
   请求 ──► on_access ──► before_gate ──► before_wal ──► before_batch ──► before_node ──► 执行
                              │                  │               │              │
                           权限闸门           WAL落盘          Raft攒批        apply
                              │                  │               │              │
                         after_gate ◄──── after_wal ◄──── after_batch ◄──── after_node
```

已有插件先例（`crates/pks-engine/src/hooks/adapters/`，按插件分文件）：
- `AccessLogHook` (on_access) — 访问记录
- `AuthzHook` / `FreshnessHook` (before_gate) — 权限/新鲜度
- `HotRegionHook` / `AuditValueHook` (after_wal) — 热区/审计
- `RaftFlowHook` (on_batch) — Raft 攒批

---

## 快速开始

### 编译

```bash
# 默认特性集（分布式+国密+向量+图+空间+SQL 全量；不含 C/S HTTP、对象存储冷层、PG 线协议）
cargo build --release

# 最小化裁剪（纯明文 + API Key 认证）
cargo build --release --no-default-features

# 信创场景（国密 + ARM64）
cargo build --release --target aarch64-unknown-linux-gnu --features crypto-gm
```

### 测试与构建分层（低配机友好）

重型目标（TPC-H/向量基准、tests/ 性能脚本）默认**不编译**——`cargo test`
只编 4 个 bin + 500 个常规测试目标，clone 后不会被 20 个 rustc 压死：

```bash
cargo test                        # 默认测试集（正确性回归）
just test-fast                    # release-fast 档快速迭代（无 LTO+增量编译）
just diag                         # 600K 行三层扫描诊断（tiered 对账工具）
cargo test --features manual-bench --test bench_csv_100m_stress   # 重型基准按需
```

首次全量编译前建议 `export CARGO_BUILD_JOBS=4`（4 核 8G 机器）。

### 验证快速开始（clone 后三步确认环境健康）

```bash
# ① 编译门（~25s，增量缓存后更快）
cargo check --lib

# ② 快速冒烟（~17s，DSQP 真实入口 E2E：建表/插入/查询/JOIN/事务）
cargo test --test dsqp_release_gate_e2e_tests -- --test-threads=2

# ③ 全量回归（21 套件 ~10min；含真实网络 HTTP/限流/分布式/图边界）
cargo test --test dsqp_release_gate_e2e_tests --test dsqp_release_gate_intent_e2e_tests \
  --test dsqp_spec_e2e_conformance_tests --test dsqp_spec_e2e_conformance_batch2_tests \
  --test dsqp_spec_e2e_conformance_batch3_tests --test graph_boundary_tests \
  --test mcp_transaction_integration_tests --test join_operations_tests \
  --test cov_r6_protocol_tests --test actuate_tests --test memory_and_watch_operations_tests \
  --test admin_dual_channel_tests --test executor_dispatch_post_tests \
  --test v16_finalization_tests --test dsqp_operation_boundary_tests --test dsqp_meta_fuzz \
  --test executor_vector_search_ops_tests --test http_network_smoke_tests \
  --test rate_limit_matrix_tests --test tcp_network_tests --test raft_model_check_tests \
  -- --test-threads=2
```

预期全绿（0 failed / 0 ignored）。TLS 面按需：`cargo test --test http_network_tls_tests --features tls`。
验收口径与 spec 覆盖矩阵见 `docs/reports/20260828-dsqp-release-verification.md`。

### workspace 多 crate 布局与编译预期（Plan34）

本仓库是 Cargo workspace：32 个成员 crate（`crates/pks-*`）+ 根包 `pks-db`
（facade——bins/benches/examples/跨域集成测试留根，`pub use pks_x as x`
重导出使 `cargo add pks-db` 下游零感知）。

**编译预期（如实）**：
- **冷编译无改善**——代码总量不变，冷缓存全量编译时长与拆分前同级
  （CI 靠 rust-cache 增量；本机冷 `cargo check --lib` 锚点 ~5.5 分钟，
  见 benches/reports/build_profile_report.md）。拆分解决的是
  **改一行→全量重编**（增量 build 2m12s→1m20s，touch 后单测构建
  14.6s），不是冷启动。
- **单 crate 迭代**：改 `crates/pks-storage` 等成员 crate 后，
  `cargo check -p pks-storage` 只编该 crate 及其依赖，秒级。
完整分层说明与 BEFORE/AFTER 构建数据见 `benches/reports/build_profile_report.md`。

### Python 使用（零安装，ctypes 直调）

```python
from pksdb import PksDb

db = PksDb()  # 加载 dll，打开内存数据库

# DSQP 操作
db.execute({
    "operation": "insert",
    "table": "users",
    "data": {"name": "Alice", "age": 28}
})

result = db.execute({
    "operation": "select",
    "table": "users",
    "filters": {"users": {"age": {"$gt": 25}}},
    "fields": {"users": ["name", "age"]}
})
```

**不需要 pip install，不需要 PyO3。** `cargo build --release` 后把 dll 路径告诉 SDK 就行。

### DSQP 协议

```json
{
  "operation": "select",
  "table": "users",
  "filters": { "users": { "status": 1, "age": { "$gt": 25 } } },
  "fields": { "users": ["id", "name"] },
  "pagination": { "limit": 10, "offset": 0 },
  "order_by": [{ "field": "name", "direction": "asc" }],
  "sensitive": ["email"]
}
```

支持的过滤运算符：`$eq` / `$ne` / `$gt` / `$gte` / `$lt` / `$lte` / `$in` / `$like`

---

## 编译时按需打包

插件优先解决"运行时按需挂载"；Feature 解决"编译时按需打包"。

| Feature | 能力 | 关掉后 fallback |
|---------|------|----------------|
| `crypto-gm` | SM2/SM3/SM4/SM9 国密 | PassthroughEncryptor 明文 + API Key 认证 |
| `distributed` | Multi-Raft + gRPC | 单机模式 |
| `vector-search` | HNSW + DiskANN 向量检索 | 不编译 |
| `graph` | GraphStore + Cypher + GraphRAG | 不编译 |
| `spatial` | R*-Tree 空间索引 | 不编译 |
| `gpu` | GPU 向量加速 | CPU 标量路径 |
| `sql-compat` | SQL 兼容层 | 不编译 |
| `http-server` | MCP HTTP/SSE 服务 | 仅进程内 / stdio 调用 |
| `object-store` | S3/OSS/MinIO 冷层（云原生形态） | LocalFile 本地冷层 |
| `pg-wire` | PostgreSQL 线协议直连 | 仅原生 / HTTP 入口 |
| `pg-wire-tls` | PG 线协议 TLS | 明文（需显式开启） |
| `flight-sql` | Arrow Flight SQL（gRPC 流式 SQL over Arrow，ADBC/pandas/polars 直连） | 不编译（进程内 Arrow / Parquet 导出口不受影响） |

五种部署形态对应的最小 feature 组合：

| 部署形态 | 最小 feature 组合 |
|---|---|
| 嵌入式 | `--no-default-features --features embedded`（向量+全文+图+AI 原生+SQL 核心） |
| 传统 C/S | `--features http-server`（`distributed` 隐含 `http-server`） |
| 分布式 | 默认（`distributed` 在 default） |
| AI 原生 | 默认（`ai-native` + `vector-search` 在 default） |
| 云原生 | `--features "distributed,object-store"`（冷层下沉 + 无状态计算节点） |

组合已进 CI：ARM64 信创组合、`object-store` 的 MinIO 真机 job、macOS `--no-default-features` 编译。

```bash
# 只打包需要的能力
cargo build --no-default-features --features "crypto-gm,distributed"
```

---

## CI/CD 质量保障

30+ CI 门禁全部阻断（非装饰性）：

| 门禁类别 | 门禁数 | 说明 |
|----------|--------|------|
| 跨平台矩阵 | 3 | Linux / Windows / macOS |
| ARM64 信创 | 1 | aarch64 + crypto-gm 交叉编译验证 |
| 安全检查 | 9 | 信息泄露/并发/密码学/持久化/供应链/密钥/许可证/备份 |
| 代码质量 | 4 | 文件长度/测试占比/代码重复/注释密度 |
| 第三方工具 | 4 | cargo-deny / jscpd / semgrep / typos |
| 覆盖率 | 1 | cargo-llvm-cov 60% floor + 1% 漂移回归（当前基线 75%） |
| 时序安全 | 1 | dudect 常量时间验证（SM4/SM2/SM3） |
| 崩溃恢复 | 1 | failpoints 故障注入测试 |
| 防回归 | 2 | 内置角色护栏 + CLAIM 不变量 lint |
| Fuzz | 44 | cargo-fuzz targets（bitcask/pax/filter/sql/pgwire/resp/国密等） |

## 性能基线

### TPC-H（OLAP 查询）

| 指标 | 值 |
|:---|:---|
| 数据集 | SF=0.01（600,000 行 lineitem，8 表） |
| 加载耗时 | 16.7s（DSQP Insert 批 1000） |
| 查询延迟分布 | 75ms（Q16）~ 1.4s（Q21），中位 **600ms** |
| 5 表 JOIN | 531~754ms |
| Decimal128 | 全链路零错误 |

详细 22 查询结果见 [`benches/reports/tpch_report.md`](benches/reports/tpch_report.md)。

### 与顶级数据库对比（公开数据）

| 数据库 | 单查询延迟（SF=0.01~0.1） | 特点 |
|:---|:---|:---|
| **DuckDB** | ~5-50ms | 向量化列存原生，进程内零拷贝 |
| **ClickHouse** | ~10-80ms | 纯列存 + 激进预聚合 |
| **PostgreSQL** | ~100-500ms | 行存 + 并行 seq scan |
| **PKS-DB** | 75-1400ms，中位 ~600ms | PAX 列存 + Bitcask 热区 + DataFusion |

> 数据来源：PKS-DB 为实测（2026-08-01, 32核 Windows/x86_64）；DuckDB/PostgreSQL/ClickHouse 为公开 benchmark/官方文档。
> 完整对比分析见 [`benches/reports/db_comparison_20260801.md`](benches/reports/db_comparison_20260801.md) 和 [`benches/reports/tpch_gap_analysis.md`](benches/reports/tpch_gap_analysis.md)。

### 写入吞吐（内存模式，单线程）

| 场景 | 吞吐 | 对比参照 |
|:---|---:|:---|
| 3 列 I64 Typed | **40M rows/s** | PostgreSQL COPY ~100K rows/s（**400x**） |
| 25 列混合 Typed | **5.5M rows/s** | PostgreSQL COPY ~100K rows/s（**55x**） |
| 25 列混合 Binary | **2.5M rows/s** | ClickHouse 同步插入 ~1-5M rows/s |

详细多维度基线见 [`benches/reports/baseline.json`](benches/reports/baseline.json)。

---

## 项目结构

```
pks-db/
├── crates/                       # 32 个成员 crate —— 域逻辑在这里
│   ├── pks-common/               # 基础类型 / DSQP 协议 / 存储 trait
│   ├── pks-hooks/                # PksHook trait + HookRegistry（14 挂载点）
│   ├── pks-storage/              # PaxBackend（PAX 列存）+ 冷热分层
│   ├── pks-bitcask/              # bitcask L0 热区行缓冲 + GC
│   ├── pks-vector/               # HNSW / DiskANN / IVF / BM25 / 混合检索
│   ├── pks-graph/ pks-spatial/   # 图存储 + Cypher / R*-Tree 空间索引
│   ├── pks-executor/             # DSQP 直译执行器（OCC 事务）
│   ├── pks-datafusion/           # Arrow / DataFusion 路由与适配
│   ├── pks-sql-compat/           # SQL 方言兼容层
│   ├── pks-distributed/          # Multi-Raft + gRPC + 存算分离
│   ├── pks-pgwire/ pks-mywire/ pks-resp/  # 三生态线协议直连（+ pks-flight Arrow Flight SQL）
│   ├── pks-mcp/                  # MCP Server（HTTP/SSE）
│   └── pks-engine/ pks-auth/ pks-crypto/ …
├── src/                          # 根包 pks-db：facade + bin/bench/cli + C ABI
│   ├── lib.rs                    # 库入口 + C ABI 导出
│   ├── hooks/mod.rs              # 转发到 pks-hooks（插件实现在该 crate）
│   └── protocol/ executor/ …     # 薄转发层（域逻辑见 crates/）
├── tests/                        # 集成测试（含 SLT 语料 runner）
├── corpus/                       # SQL 兼容语料（pg-regress / mysql-mtr / 自有）
├── fuzz/                         # cargo-fuzz targets（44 个）
├── benches/                      # 性能基准
├── docs/                         # 设计 / 计划 / 审计 / 门禁文档
└── .github/workflows/            # CI/CD pipeline
```

---

## 文档

### 入门

| 文档 | 说明 |
|------|------|
| [安装指南](INSTALL.md) | 各平台编译安装说明 |
| [3 分钟 Hello World](QUICKSTART.md) | 最快上手指南 |
| [架构设计](docs/architecture.md) | 系统架构与设计决策 |

### 核心参考

| 文档 | 说明 |
|------|------|
| [DSQP 协议规范](docs/dsqp.md) | DSQP v1.6 完整协议规范 |
| [路线图](docs/roadmap.md) | 版本规划 |
| [国密合规](docs/crypto-gm-compliance.md) | SM2/SM3/SM4/SM9 信创合规 |
| [审计 SOP](docs/AUDIT-SOP.md) | 代码审核标准 |

### 社区 & 贡献

| 文档 | 说明 |
|:---|:---|
| [贡献指南](CONTRIBUTING.md) | 开发环境、代码规范、PR 流程 |
| [行为准则](CODE_OF_CONDUCT.md) | 社区行为准则 |
| [安全政策](SECURITY.md) | 漏洞报告与安全声明 |
| [开发治理](docs/GOVERNANCE.md) | 代码质量门禁 / 测试分层 / 发布节奏 / 安全响应 / 依赖管理 |
| [审计 SOP](docs/AUDIT-SOP.md) | 代码审核标准 |

---

## License

Apache-2.0

第三方内容（PostgreSQL/pgvector 回归语料等）的版权声明与许可文本见
[THIRD_PARTY_NOTICES](docs/THIRD_PARTY_NOTICES.md)。
