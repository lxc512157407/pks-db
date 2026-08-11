# PKS-DB 插件注册中心设计（Plugin Registry Design）

> **文档级别**：设计文档  
> **最后更新**：2026-08-11  
> **对应路线图**：Phase 2-E — 插件生态的发现/版本/安装机制

---

## 1. 设计目标

PKS-DB 的 `PksHook` 插件体系需要一个**注册中心**来解决：

| 问题 | 当前状态（Phase 2-D） | 目标（Phase 2-E） |
|:---|:---|:---|
| **发现** | 手动在代码中 `register()` | 扫描目录 / HTTP API 发现 |
| **元数据** | 仅有 `name()` 方法 | TOML manifest（版本/依赖/权限） |
| **版本管理** | 无 | 语义版本号 + 兼容性检查 |
| **安装状态** | 无追踪 | installed / available 状态机 |

---

## 2. 插件 Manifest 格式

### 2.1 TOML Schema

每个插件一个 `plugins/<name>.toml` 文件：

```toml
# plugins/rate-limit.toml

name = "rate-limit"
version = "1.0.0"
description = "Token bucket rate limiting per principal"

# 挂载点：该插件 override 了哪些 PksHook 方法
mount_points = ["before_gate", "after_gate"]

# 权限声明：插件需要的系统资源
permissions = ["network"]

# 依赖：其他插件必须先安装（预留）
[dependencies]
# audit-log = ">=1.0"

# 作者/许可证（预留）
[meta]
author = "PKS-DB Team"
license = "MIT"
homepage = "https://github.com/..."
```

### 2.2 字段说明

| 字段 | 类型 | 必填 | 说明 |
|:---|:---|:---|:---|
| `name` | string | ✅ | 唯一标识符，kebab-case |
| `version` | string | ✅ | 语义版本号 `MAJOR.MINOR.PATCH` |
| `description` | string | ✅ | 一句话描述 |
| `mount_points` | string[] | ✅ | 覆盖的挂载点列表 |
| `permissions` | string[] | ❌ | 需要的权限（network/fs/crypto...） |
| `dependencies` | map | ❌ | 依赖的其他插件 |
| `meta` | map | ❌ | 作者/许可证/主页 |

### 2.3 挂载点枚举

```text
on_access      — 认证前访问记录
before_gate    — 闸门前（可短路）
after_gate     — 闸门后
before_wal     — WAL 前
after_wal      — WAL 后
before_batch   — 攒批前
on_batch       — 攒批执行（可失败）
after_batch    — 攒批后
before_node    — apply 前
after_node     — apply 后
```

---

## 3. PluginRegistry API

```rust
pub struct PluginRegistry {
    discovered: HashMap<String, PluginManifest>,
    installed: Vec<String>,
}

impl PluginRegistry {
    /// 扫描目录发现插件（读取所有 .toml）
    pub fn discover(&mut self, dir: &Path) -> Result<usize, String>;

    /// 列出所有已发现的插件（含安装状态）
    pub fn list(&self);

    /// 安装插件到 HookRegistry
    pub fn install(&mut self, name: &str, registry: &HookRegistry) -> Result<(), String>;

    /// 卸载插件（预留 — 需要 HookRegistry::unregister 支持）
    pub fn uninstall(&mut self, name: &str) -> Result<(), String>;

    /// 查询插件信息
    pub fn info(&self, name: &str) -> Option<&PluginManifest>;

    /// 版本兼容性检查
    pub fn check_compatibility(&self, name: &str, required: &str) -> bool;
}
```

---

## 4. 安装流程

```text
                    ┌──────────────┐
                    │  plugins/    │
                    │  *.toml      │
                    └──────┬───────┘
                           │ discover()
                           ▼
               ┌───────────────────────┐
               │  PluginRegistry       │
               │  discovered: {...}    │
               └───────────┬───────────┘
                           │ install("rate-limit")
                           ▼
               ┌───────────────────────┐      ┌──────────────────┐
               │  匹配插件名 →          │─────▶│  HookRegistry    │
               │  Arc<dyn PksHook>     │      │  register(hook)  │
               └───────────────────────┘      └──────────────────┘
```

### 4.1 当前实现（编译时匹配）

```rust
let hook: Arc<dyn PksHook> = match name {
    "rate-limit" => RateLimitHook::new(...),
    "schema-validator" => SchemaValidatorHook::new(...),
    "data-masking" => DataMaskingHook::new(...),
    _ => return Err("无内置实现"),
};
registry.register(hook);
```

### 4.2 未来演进（动态加载）

| 阶段 | 机制 | 优势 | 劣势 |
|:---|:---|:---|:---|
| **当前** | 编译时匹配 | 零运行时开销、类型安全 | 需重编译 |
| **Phase 3** | WASM 模块 | 多语言插件、沙箱隔离 | 加载开销 ~1ms |
| **Phase 4** | HTTP registry | 类似 npm install、远程拉取 | 网络依赖 |

---

## 5. 版本管理

### 5.1 语义版本号

```text
MAJOR.MINOR.PATCH
  │     │     │
  │     │     └── 向后兼容的 bug 修复
  │     └──────── 向后兼容的新功能
  └────────────── 不兼容的 API 变更
```

### 5.2 兼容性检查

```rust
fn check_compatibility(&self, name: &str, required: &str) -> bool {
    let installed = self.discovered.get(name)?.version_tuple();
    let required = parse_version(required);
    // MAJOR 必须一致，installed >= required
    installed.0 == required.0
        && (installed.1 > required.1
            || (installed.1 == required.1 && installed.2 >= required.2))
}
```

---

## 6. 与竞品对比

| 维度 | npm (Node.js) | cargo (Rust) | PostgreSQL EXTENSION | **PKS-DB Plugin Registry** |
|:---|:---|:---|:---|:---|
| **发现** | registry.npmjs.org | crates.io | CREATE EXTENSION | 目录扫描 / HTTP API |
| **元数据** | package.json | Cargo.toml | .control 文件 | TOML manifest |
| **版本** | semver | semver | 手动 | semver |
| **安装** | npm install | cargo add | CREATE EXTENSION | `pks plugin install` |
| **沙箱** | ❌ | ❌ | ❌ | ✅（Phase 3 WASM） |
| **语言** | JavaScript | Rust | C | Rust（→ WASM） |

---

## 7. CLI 设计（预留）

```bash
# 列出可用插件
pks plugin list

# 安装插件
pks plugin install rate-limit

# 卸载插件
pks plugin uninstall rate-limit

# 查看插件信息
pks plugin info rate-limit

# 搜索插件
pks plugin search "rate"
```

---

## 8. 安全考量

| 风险 | 缓解措施 |
|:---|:---|
| 恶意插件 | Phase 3 WASM 沙箱隔离 |
| 权限滥用 | manifest 声明 permissions，安装时确认 |
| 版本冲突 | semver 兼容性检查 |
| 供应链攻击 | manifest 签名（预留） |

---

## 9. 演示运行

```bash
cargo run --example plugin_registry_demo
```

输出：
```
阶段 1：扫描插件目录（discover）
   📦 发现插件: rate-limit v1.0.0 — Token bucket rate limiting per principal
   📦 发现插件: schema-validator v0.2.1 — Validates incoming DML...
   📦 发现插件: data-masking v1.2.0 — Masks sensitive columns...

阶段 2：列出已发现插件（list）
   ⬜ available data-masking      v1.2.0    mounts=[after_node]
   ⬜ available rate-limit        v1.0.0    mounts=[before_gate, after_gate]
   ⬜ available schema-validator  v0.2.1    mounts=[before_gate]

阶段 3：安装插件到 HookRegistry（install）
   ✅ 已安装 rate-limit v1.0.0 → HookRegistry
   ✅ 已安装 schema-validator v0.2.1 → HookRegistry
   ✅ 已安装 data-masking v1.2.0 → HookRegistry

阶段 4：验证钩子链生效
   ✅ 正常 Insert → 放行（rate-limit 令牌消耗）
   ✅ forbidden_table Delete → 被拒绝（schema-validator）
   ✅ 令牌耗尽 → rate-limit 拒绝
```

---

## 10. 路线图

| 里程碑 | 内容 | 时间 |
|:---|:---|:---|
| **Phase 2-E** ✅ | TOML manifest + 目录扫描 + 编译时匹配 | 2026-08 |
| **Phase 3-A** | WASM 模块加载（wasmtime 集成） | 2026-Q4 |
| **Phase 3-B** | 插件热加载（运行时注册/卸载） | 2027-Q1 |
| **Phase 3-C** | HTTP registry API + CLI 工具 | 2027-Q2 |
| **Phase 3-D** | manifest 签名 + 验证 | 2027-Q3 |
