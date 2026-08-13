// ─────────────────────────────────────────────────────────────────────────────
// PKS-DB 插件注册中心演示（Plugin Registry）
//
// 展示插件发现 → manifest 解析 → 版本检查 → 注册到 HookRegistry 的完整流程：
//   1. 扫描 plugins/ 目录下的 .toml manifest
//   2. 解析每个 manifest（name/version/description/mount_points/permissions）
//   3. 列出已发现的插件（类似 `pks plugin list`）
//   4. 安装一个插件到 HookRegistry（模拟 `pks plugin install rate-limit`）
//   5. 验证钩子链生效
//
// 运行方式：
//   cargo run --example plugin_registry_demo
// ─────────────────────────────────────────────────────────────────────────────

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use pks_db::hooks::{GateAction, HookCtx, HookRegistry, PksHook};
use pks_db::storage::wal::WalOpType;
use serde::Deserialize;

// ── 插件 Manifest 定义（TOML 格式） ─────────────────────────────────────────

/// 插件清单文件（plugins/<name>.toml）
///
/// 每个 manifest 描述一个插件的元数据：
///   name = "rate-limit"
///   version = "1.0.0"
///   description = "..."
///   mount_points = ["before_gate", "after_gate"]
///   permissions = ["network"]
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
struct PluginManifest {
    name: String,
    version: String,
    description: String,
    #[serde(default)]
    mount_points: Vec<String>,
    #[serde(default)]
    permissions: Vec<String>,
}

impl PluginManifest {
    /// 语义版本号解析（major.minor.patch）
    fn version_tuple(&self) -> (u32, u32, u32) {
        let parts: Vec<&str> = self.version.split('.').collect();
        let major = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
        let minor = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let patch = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        (major, minor, patch)
    }
}

// ── 插件注册中心 ────────────────────────────────────────────────────────────

/// 插件注册中心：管理插件的发现、版本、安装状态。
///
/// 类似 npm registry / cargo registry，但是针对 PksHook 插件。
/// 生产环境可对接 HTTP API（GET /plugins, POST /plugins/install）。
struct PluginRegistry {
    /// 已发现的插件（name → manifest）
    discovered: HashMap<String, PluginManifest>,
    /// 已安装的插件名（已注册到 HookRegistry 的）
    installed: Vec<String>,
}

impl PluginRegistry {
    fn new() -> Self {
        Self {
            discovered: HashMap::new(),
            installed: Vec::new(),
        }
    }

    /// 扫描目录下的所有 .toml manifest
    fn discover(&mut self, dir: &Path) -> Result<usize, String> {
        let entries = std::fs::read_dir(dir).map_err(|e| format!("读取目录失败: {}", e))?;

        let mut count = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                let content =
                    std::fs::read_to_string(&path).map_err(|e| format!("读取 {:?} 失败: {}", path, e))?;
                match toml::from_str::<PluginManifest>(&content) {
                    Ok(manifest) => {
                        println!(
                            "   📦 发现插件: {} v{} — {}",
                            manifest.name, manifest.version, manifest.description
                        );
                        self.discovered.insert(manifest.name.clone(), manifest);
                        count += 1;
                    }
                    Err(e) => {
                        eprintln!("   ⚠️  跳过无效 manifest {:?}: {}", path, e);
                    }
                }
            }
        }
        Ok(count)
    }

    /// 列出所有已发现的插件
    fn list(&self) {
        println!("\n   📋 已发现插件 ({})：", self.discovered.len());
        let mut plugins: Vec<&PluginManifest> = self.discovered.values().collect();
        plugins.sort_by(|a, b| a.name.cmp(&b.name));
        for p in &plugins {
            let status = if self.installed.contains(&p.name) {
                "✅ installed"
            } else {
                "⬜ available"
            };
            println!(
                "      {} {:<20} v{:<8} mounts=[{}] {}",
                status,
                p.name,
                p.version,
                p.mount_points.join(", "),
                p.description
            );
        }
    }

    /// 安装插件到 HookRegistry
    fn install(&mut self, name: &str, registry: &HookRegistry) -> Result<(), String> {
        let manifest = self
            .discovered
            .get(name)
            .ok_or_else(|| format!("插件 '{}' 未在 registry 中发现", name))?
            .clone();

        // 根据插件名分发到对应的 PksHook 实现
        // 生产环境可用 dynlib / wasm 加载；此处用编译时匹配
        let hook: Arc<dyn PksHook> = match name {
            "rate-limit" => RateLimitHook::new(
                "rate-limit",
                manifest.version_tuple(),
                3,
                1,
            ),
            "schema-validator" => SchemaValidatorHook::new("schema-validator"),
            "data-masking" => DataMaskingHook::new("data-masking"),
            _ => return Err(format!("插件 '{}' 无内置实现（需动态加载）", name)),
        };

        registry.register(hook);
        self.installed.push(name.to_string());

        println!(
            "   ✅ 已安装 {} v{} → HookRegistry (mounts: [{}])",
            name,
            manifest.version,
            manifest.mount_points.join(", ")
        );
        Ok(())
    }
}

// ── 内置插件实现 ────────────────────────────────────────────────────────────

/// 令牌桶限流（同 plugin_template，但带版本号）
struct RateLimitHook {
    name: &'static str,
    version: (u32, u32, u32),
    capacity: u64,
    #[allow(dead_code)]
    refill_per_sec: u64,
    tokens: AtomicU64,
}

impl RateLimitHook {
    fn new(name: &'static str, version: (u32, u32, u32), capacity: u64, refill_per_sec: u64) -> Arc<Self> {
        Arc::new(Self {
            name,
            version,
            capacity,
            refill_per_sec,
            tokens: AtomicU64::new(capacity),
        })
    }
}

impl PksHook for RateLimitHook {
    fn name(&self) -> &'static str {
        self.name
    }

    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
        let current = self.tokens.load(Ordering::Relaxed);
        if current > 0 {
            self.tokens.fetch_sub(1, Ordering::Relaxed);
            GateAction::Continue
        } else {
            GateAction::ShortCircuit(Err(pks_db::error::PksError::Internal(format!(
                "Rate limit exceeded (v{}.{}.{}, capacity={})",
                self.version.0, self.version.1, self.version.2, self.capacity
            ))))
        }
    }
}

/// Schema 校验（拒绝带 "DROP" 的 SQL）
struct SchemaValidatorHook {
    name: &'static str,
}

impl SchemaValidatorHook {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self { name })
    }
}

impl PksHook for SchemaValidatorHook {
    fn name(&self) -> &'static str {
        self.name
    }

    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 检查操作是否危险（演示：拒绝 Delete on "forbidden_table"）
        if ctx.op_type == WalOpType::Delete && ctx.table == "forbidden_table" {
            GateAction::ShortCircuit(Err(pks_db::error::PksError::Internal(
                "Schema validator: DELETE on forbidden_table denied".into(),
            )))
        } else {
            GateAction::Continue
        }
    }
}

/// 数据脱敏（after_node 标记已处理）
struct DataMaskingHook {
    name: &'static str,
}

impl DataMaskingHook {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self { name })
    }
}

impl PksHook for DataMaskingHook {
    fn name(&self) -> &'static str {
        self.name
    }

    fn after_node(&self, ctx: &HookCtx, _result: &pks_db::error::PksResult<()>) {
        // 演示：记录脱敏处理
        eprintln!(
            "[{}] 数据脱敏已处理: table={} key={}",
            self.name, ctx.table, ctx.key
        );
    }
}

// ── 辅助函数 ────────────────────────────────────────────────────────────────

fn section(title: &str) {
    println!("\n╔═══════════════════════════════════════════════════════════════╗");
    println!("║  {:<63}║", title);
    println!("╚═══════════════════════════════════════════════════════════════╝");
}

fn plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("plugin_registry_demo")
        .join("plugins")
}

// ── 主流程 ───────────────────────────────────────────────────────────────────

fn main() {
    println!("╔═══════════════════════════════════════════════════════════════╗");
    println!("║    PKS-DB 插件注册中心演示（Plugin Registry）              ║");
    println!("║    扫描 manifest → 发现插件 → 安装到 HookRegistry          ║");
    println!("╚═══════════════════════════════════════════════════════════════╝");

    let dir = plugins_dir();
    println!("\n📁 插件目录: {}", dir.display());

    // 1. 发现
    section("阶段 1：扫描插件目录（discover）");
    let mut plugin_registry = PluginRegistry::new();
    let count = plugin_registry.discover(&dir).expect("扫描失败");
    println!("\n   ✅ 发现 {} 个插件", count);

    // 2. 列出
    section("阶段 2：列出已发现插件（list）");
    plugin_registry.list();

    // 3. 安装到 HookRegistry
    section("阶段 3：安装插件到 HookRegistry（install）");
    let hook_registry = HookRegistry::new();

    plugin_registry.install("rate-limit", &hook_registry).expect("安装失败");
    plugin_registry.install("schema-validator", &hook_registry).expect("安装失败");
    plugin_registry.install("data-masking", &hook_registry).expect("安装失败");

    println!("\n   📊 HookRegistry 当前钩子数: {}", hook_registry.len());

    // 4. 验证钩子链生效
    section("阶段 4：验证钩子链生效");

    // 4a. 正常请求 → 放行（消耗 1 个 rate-limit 令牌）
    let ctx = HookCtx::request(WalOpType::Insert, "users", 1);
    let result = hook_registry.run_before_gate(&ctx);
    match result {
        None => println!("   ✅ 正常 Insert → 放行（rate-limit 令牌消耗）"),
        Some(Err(e)) => println!("   ❌ 意外拒绝: {}", e),
        _ => {}
    }

    // 4b. 禁止表 Delete → schema-validator 拒绝
    let ctx = HookCtx::request(WalOpType::Delete, "forbidden_table", 1);
    let result = hook_registry.run_before_gate(&ctx);
    match result {
        Some(Err(e)) => println!("   ✅ forbidden_table Delete → 被拒绝: {}", e),
        None => println!("   ❌ 意外放行（应被 schema-validator 拒绝）"),
        _ => {}
    }

    // 4c. 耗尽令牌 → rate-limit 拒绝
    println!("\n   💧 耗尽 rate-limit 令牌（再连续 2 次请求）...");
    for i in 1..=2 {
        let ctx = HookCtx::request(WalOpType::Insert, "users", i);
        let _ = hook_registry.run_before_gate(&ctx);
    }
    let ctx = HookCtx::request(WalOpType::Insert, "users", 99);
    let result = hook_registry.run_before_gate(&ctx);
    match result {
        Some(Err(e)) => println!("   ✅ 令牌耗尽 → rate-limit 拒绝: {}", e),
        None => println!("   ❌ 意外放行（应被 rate-limit 拒绝）"),
        _ => {}
    }

    // 5. 最终状态
    section("阶段 5：最终插件状态");
    plugin_registry.list();

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("🎯 插件注册中心演示完成");
    println!();
    println!("   关键 takeaways：");
    println!("   1. TOML manifest 描述插件元数据（name/version/mounts/permissions）");
    println!("   2. PluginRegistry::discover() 扫描目录发现可用插件");
    println!("   3. PluginRegistry::install() 注册到 HookRegistry");
    println!("   4. 多个插件按注册顺序组成钩子链（rate-limit → schema-validator）");
    println!();
    println!("   生产演进路线：");
    println!("   - 当前：编译时匹配插件名 → Arc<dyn PksHook>");
    println!("   - Phase 3：wasm 模块加载（多语言插件）");
    println!("   - Phase 4：HTTP registry API（类似 npm / cargo）");
}
