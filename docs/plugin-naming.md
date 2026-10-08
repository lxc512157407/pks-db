# 插件命名规范（铁律 25）

> **版本**：v1.0（Plan 18 Phase 1）
> **铁律来源**：[.trae/rules/project_rules.md §铁律 25](../.trae/rules/project_rules.md#铁律-25-详解插件命名规范强制)
> **设计来源**：[Plan 18 §18.1](../plans/plan18.md)

## 1. 三层命名体系

### 1.1 第 1 层：Crate 名（Cargo.toml）

```
pks-plugin-<category>-<name>           # 官方插件
<vendor>-pks-plugin-<category>-<name>  # 第三方插件
```

#### 类别缩写

| 缩写 | category | 含义 |
|------|----------|------|
| `proto` | Protocol | 协议插件（DSQP、SQL 适配器、MCP） |
| `storage` | Storage | 存储引擎插件 |
| `sec` | Security | 安全插件 |
| `obs` | Observability | 可观测性插件 |
| `opt` | Optimizer | 查询优化器插件 |
| `index` | Index | 索引插件（HNSW、DiskANN、BM25、GPU） |

#### 示例

| 插件 | crate 名 |
|------|---------|
| 官方 GPU 加速 | `pks-plugin-index-gpu` |
| 官方 HNSW 索引 | `pks-plugin-index-hnsw` |
| 官方 MCP 协议 | `pks-plugin-proto-mcp` |
| 官方 RBAC 权限 | `pks-plugin-sec-rbac` |
| 第三方 FAISS | `acme-pks-plugin-index-faiss` |

### 1.2 第 2 层：`name()` 字符串（PluginRegistry 注册）

```
<category>:<vendor>.<name>
```

- `<category>`：6 选 1（`protocol` / `storage` / `security` / `observability` / `optimizer` / `index`）
- `<vendor>`：官方用 `pks`，第三方用 vendor id
- `<name>`：snake_case 具体名

#### 正则校验

```
^(protocol|storage|security|observability|optimizer|index):[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$
```

#### 示例

| 插件 | name() |
|------|--------|
| 官方 Bitcask | `storage:pks.bitcask` |
| 官方 PAX | `storage:pks.pax` |
| 官方 SM Crypto | `security:pks.sm_crypto` |
| 官方 DSQP | `protocol:pks.dsqp` |
| 官方 HNSW | `index:pks.hnsw` |
| 第三方 FAISS | `index:acme.faiss` |

### 1.3 第 3 层：目录结构

```
pks-db/                            # 主仓库
├── src/
│   └── plugin/                    # 插件 trait 定义（留在主 crate）
│
├── plugins/                       # 官方可选插件（独立 crate）
│   ├── index-gpu/
│   │   ├── Cargo.toml             # name = "pks-plugin-index-gpu"
│   │   ├── README.md
│   │   └── src/
│   │       ├── lib.rs
│   │       └── tests/
│   │           └── golden_tests.rs
│   ├── proto-mcp/
│   └── sec-xinchuang/             # 已有：信创安全插件
│
├── pks-plugin-core/               # 插件公共依赖（后期提取）
│
└── Cargo.toml
    [features]
    default = ["plugin-index-gpu", ...]
```

## 2. 当前已注册插件

| 插件 | name() | 版本 | 文件 |
|------|--------|------|------|
| BitcaskEnginePlugin | `storage:pks.bitcask` | 0.6.0 | [src/plugin/storage.rs](../crates/pks-engine/src/plugin/storage.rs) |
| PaxEnginePlugin | `storage:pks.pax` | 0.6.0 | [src/plugin/storage.rs](../crates/pks-engine/src/plugin/storage.rs) |
| DsqpProtocolPlugin | `protocol:pks.dsqp` | 0.5.0 | [src/plugin/protocol.rs](../crates/pks-plugin-core/src/protocol.rs) |
| SmCryptoPlugin | `security:pks.sm_crypto` | 0.1.0 | [src/plugin/security.rs](../crates/pks-plugin-core/src/security.rs) |
| XinchuangPlugin | `security:pks.xinchuang` | 0.1.0 | [plugins/sec-xinchuang/src/plugin.rs](../plugins/sec-xinchuang/src/plugin.rs) |

## 3. 兼容层决策

**不做 `PluginRegistry::get_compatible()` 兼容层**（2026-06-21 决策）。

- `Plugin::name()` 是破坏性强制迁移，所有按 `name()` 路径查询的旧裸名必须迁移到新格式
- 按 `engine_type()` 路径（如 `create_persistent_backend_by("bitcask")`）是独立维度，不属于插件 name 查询，不改

## 4. CI 自动化

```yaml
- name: Check plugin naming (铁律 25)
  run: bash scripts/check-plugin-naming.sh
```

脚本扫描：
1. `src/plugin/` 下所有 `fn name(&self)` 的字符串字面量
2. `plugins/*/Cargo.toml` 的 crate name
3. `plugins/*/src/` 下的 `fn name(&self)` 字符串字面量

## 5. 贡献者指南

新增插件时：
1. 按 §1.1 选择 crate 名
2. 按 §1.2 实现 `name()` 返回值
3. 目录放在 `plugins/<category>-<name>/`
4. 运行 `bash scripts/check-plugin-naming.sh` 验证合规
