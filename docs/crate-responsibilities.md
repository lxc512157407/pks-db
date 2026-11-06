# crate-responsibilities.md — Crate 职责登记册（2026-10-08 立，check-repo-registry.sh 段3 对账源）

> **一句话纪律**：每个 crate 一句职责，写不出来的就该考虑合并。对账门禁双向查：
> crates/、plugins/ 下每个有 Cargo.toml 的目录必须在本表有行；本表每行必须能落到真实目录。
> **来源标注**：职责句以 Cargo.toml `description` 为底（34 个里 26 个有）；缺失的 8 个
> （pks-ai/config/datafusion/engine/mcp/pgwire/sql-compat/storage）按架构文档事实补写，
> 欢迎随后续演进修订——但改职责句请同时想想目录边界是否也该动。
> 分层自底向上：primitives → 横切组件 → 协议接入 → 执行/存储 → engine 装配。

| crate | 一句职责 | 备注 |
|:--|:--|:--|
| pks-common | 公共契约与基础原语（全仓最底层依赖） | Cargo description |
| pks-hooks | 统一钩子系统（PksHook trait + HookRegistry，14 挂载点） | Cargo description；AGENTS.md 核心范式宿主 |
| pks-plugin-core | 插件系统契约（Plugin trait + PluginRegistry） | Cargo description |
| pks-obs | 运行时可观测性组件 | Cargo description |
| pks-config | 引擎/服务端配置域（builder 与运行时配置面） | 无 description，本行即事实登记 |
| pks-crypto | 密码学域（SM2/SM3/SM4/SM9 国密 + GM feature） | Cargo description；crypto-gm feature 化对象 |
| pks-auth | 认证与授权域 | Cargo description |
| pks-format | 盘上格式（PAX 文件编解码/编码格式 v5） | 0.1.0 漂移豁免中 |
| pks-bitcask | bitcask L0 热区行缓冲（PaxBackend 的行缓冲，非独立 KV 引擎） | 版本随 workspace（0.9.2） |
| pks-storage | PaxBackend PAX 列存存储引擎（zone map/编码/扫描底座） | 无 description，本行即事实登记 |
| pks-protocol | DSQP wire 协议运行时（校验/限流/幂等缓存/系统表守卫） | Cargo description |
| pks-executor | 查询执行器（DSQP dispatch/select/join/cache/audit） | Cargo description |
| pks-sql-compat | SQL 方言兼容层（方言归一、math_functions 等兼容函数） | 无 description，本行即事实登记 |
| pks-datafusion | DataFusion 集成（PksTableProvider 扫描接入/表达式下推） | 无 description，本行即事实登记 |
| pks-engine | 引擎装配层（builder/HookRegistry 挂载/16 个钩子适配器/leader 通路） | 无 description，本行即事实登记 |
| pks-distributed | 分布式层（Raft/CDC/分片/扩缩容） | Cargo description；AGENTS.md 技术事实。注：GroupCommitWal 物理在 pks-storage（`crates/pks-storage/src/wal/group_commit.rs`），本 crate 经 shared_wal/wal_hook 消费 |
| pks-fulltext | 全文检索（BM25/RRF/分词器） | Cargo description |
| pks-vector | 向量检索（HNSW/DiskANN/IVF/SQ） | Cargo description |
| pks-graph | 图索引与图查询 | 0.12 独立版本线漂移豁免中 |
| pks-spatial | 空间索引（R-Tree） | Cargo description |
| pks-approx | 近似查询引擎 + 缓存 | Cargo description |
| pks-matview | 物化视图（增量维护） | Cargo description |
| pks-learned-index | 学习型索引（PLA/LIPP/HIRE/Walden） | Cargo description |
| pks-gpu | GPU 加速（Vulkan compute） | Cargo description |
| pks-ai | AI Agent 会话记忆（agent_memory） | 单模块 crate；无 description |
| pks-loom-models | 并发结构的 Loom 确定性仿真模型 | Cargo description；0.1.0 漂移豁免中 |
| pks-deterministic-sim | FoundationDB 式确定性全集群仿真 | Cargo description；0.1.0 漂移豁免中 |
| pks-pgwire | PostgreSQL wire 协议接入层 | 无 description，本行即事实登记 |
| pks-resp | RESP（Redis）wire 协议接入层 | 0.1.0 漂移豁免中 |
| pks-mywire | MySQL wire 协议接入层（三生态矩阵入口，文本协议+真实 SQL 执行） | Cargo description；0.1.0 漂移豁免中 |
| pks-flight | Arrow Flight SQL 服务端（gRPC 流式 SQL over Arrow，ADBC/pandas 直连；`flight-sql` feature 门控，bin pks-flight-server） | 无 description，本行即事实登记；2026-11-04 立 crate |
| pks-mcp | MCP（Model Context Protocol）server 接入 | 无 description，本行即事实登记；plan24 宿主 |
| obs-prometheus | Prometheus 指标导出插件（PksMetrics → 0.0.4 文本格式） | Cargo description；plugins/ |
| sec-xinchuang | 信创合规增强插件（hedged nonce/safegcd/dudect/openHiTLS KAT） | Cargo description；plugins/ |
| sec-pqc | 后量子密码插件骨架（ML-KEM/ML-DSA/SM2MLKEM768 预研，默认关） | Cargo description；plugins/；Plan 17 |

## 根包说明（不在对账范围，仅备忘）

根包 `pks-db`（本仓库同名）= 五形态产品入口（嵌入式 lib + C/S bin + 15 bin/23 example 显式注册），
通过 re-export 装配上述 crate；它不是 crates/ 或 plugins/ 目录成员，故不入表。
