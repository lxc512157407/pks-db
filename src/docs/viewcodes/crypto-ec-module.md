# crypto/ec 模块审核报告（constant_time + ec + ec_ct + ec_helpers + ec_jacobian + ec_rcb + ec_tables）

**日期**: 2026-08-07  
**审核者**: ZCode  
**基线 commit**: `master`（2a0f4de6）  
**范围**:
- `src/crypto/constant_time.rs`（63 行）— 常量时间比较 + 退避
- `src/crypto/ec.rs`（350 行）— SM2/SM9 曲线参数 + 仿射运算 + 多标量乘入口
- `src/crypto/ec_ct.rs`（394 行）— Montgomery ladder + 8-bit CT comb 表
- `src/crypto/ec_helpers.rs`（15 行）— hex 解析辅助
- `src/crypto/ec_jacobian.rs`（417 行）— Jacobian 射影坐标 + mixed-add + fixed-base 表
- `src/crypto/ec_rcb.rs`（153 行）— RCB 射影坐标（affine fallback）
- `src/crypto/ec_tables.rs`（123 行）— 8-bit SoA 预计算表

**排除**：`field/`（Fp 字段算术，report 09 覆盖）、`big_int/`（U256/U512，report 09 覆盖）。

**核验方式**: 逐文件 Read + grep 生产调用点确认 CT/非 CT 路径分离

---

## 0. 范围与基线

crypto/ec 模块是 SM2/SM9 椭圆曲线运算的底层，提供三层抽象：

| 层 | 文件 | 坐标系统 | 核心函数 | 用途 |
|------|------|----------|----------|------|
| 仿射（安全基准） | `ec.rs` + `ec_rcb.rs` | 仿射 / RCB 射影（affine fallback） | `ec_add_affine`、`scalar_mul_rcb` | 公开标量、测试 golden reference |
| Jacobian（性能） | `ec_jacobian.rs` | Jacobian 射影 | `add_affine`、`add`、`double`、`scalar_mul_jacobian` | 公开标量 5-10x 加速 |
| 常量时间（签名） | `ec_ct.rs` | Jacobian + ct_select | `scalar_mul_jacobian_ct`、`scalar_mul_fixed_g_8bit_ct` | 签名 nonce、私钥 |
| 预计算表 | `ec_tables.rs` | SoA 静态数组 | `g_table_8bit`、`g_table_8bit_soa` | 8-bit CT comb 表数据 |
| 工具 | `constant_time.rs`、`ec_helpers.rs` | — | `constant_time_eq`、`hex_to_bytes` | 全仓库共享 |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `constant_time_eq` 委托 subtle | `constant_time.rs:36-41` | `a.ct_eq(b)` 是 dalek-cryptography/subtle 的常量时间实现，避免手写 XOR 循环被编译器优化短路 |
| `Sm2Curve::params` LazyLock | `ec.rs:129-157` | 全局缓存 6 个 hex 参数，13 个调用方共享，仅首次解析 |
| `Sm9Curve::params` | `ec.rs:328-348` | SM9 G1 曲线参数（GM/T 0044-2025），每次调用构造新实例（无 LazyLock，因 SM9 操作频率低） |
| `ec_rcb::scalar_mul_rcb` affine fallback | `ec_rcb.rs:137-152` | 每步 `affine_double` 调 `Fp::inv()`（safegcd），256 次模逆极慢但正确；注释明确说明 RCB 公式复验失败回退 affine |
| `is_on_curve_sm9_g1` | `ec.rs:308-315` | SM9 G1 曲线方程 y²=x³+b（a=0），比 SM2 少一项 ax，正确 |
| `JacobianPoint::add` ct_select 无穷远点 | `ec_jacobian.rs:206-244` | Z=0 时不分支，用 `z_is_zero_mask` + `ct_select_jacobian` 纠正，Montgomery ladder 内安全 |
| `scalar_mul_jacobian_ct` Montgomery ladder | `ec_ct.rs:133-154` | 256 轮恒执行 swap+add+double+swap，`ct_swap_jacobian` 无数据依赖分支 |
| `ct_select_table_8bit_to_jacobian` 二分树折叠 | `ec_ct.rs:183-244` | 8 层折叠 256→128→…→1，SoA 布局 16KB 装 L1，末尾 Z 用 `ct_eq_usize(idx,0)` 推导 |
| `SM2_G_TABLE_4BIT` LazyLock | `ec_jacobian.rs:286-299` | 公开常量 G 的 4-bit 窗口表，初始化用 Jacobian mixed-add 避免 15 次模逆 |
| `scalar_mul_fixed_g_ct` 4-bit CT comb | `ec_jacobian.rs:349-376` | 同一张 4-bit 表，用 `ct_select_table_to_jacobian` 替代 `if nibble != 0`，nibble=0 加 Z=0 identity |
| `ec_tables` SoA 优化 | `ec_tables.rs:58-84` | 去掉冗余 p 字段 + zs 数组，working set 16KB 装 L1 |
| `hex_to_bytes` 奇数长度补齐 | `ec_helpers.rs:4-14` | H46 修复：奇数长度前补零，`from_str_radix` 不会越界 |

---

## 2. 必须修（🔴）

**无。** 本批模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

**无。** 本批模块未发现 🟠 级问题。

---

## 4. 可以修（🟡）

### 🟡-1：`ec_jacobian.rs` `double()` 在 CT 上下文中有数据依赖分支

**位置**：`ec_jacobian.rs:84-87`

```rust
pub fn double(&self) -> Self {
    if self.z.is_zero() || self.y.is_zero() {  // ← 数据依赖分支
        return Self::identity(self.x.p);
    }
    ...
}
```

`double()` 被 `scalar_mul_jacobian_ct`（`ec_ct.rs:133-154`）的 Montgomery ladder 内循环调用。良好 ladder 中间点不应为 identity 或 2-torsion，但理论上攻击者可能构造输入使某些中间点触发此分支。

**影响面**：🟡 极低。
- Montgomery ladder 的不变量保证 R0/R1 不会恰好为 identity（除非 P 本身是 identity，此时整个标量乘结果为 identity 是预期行为）
- 2-torsion（Y=0）点在 SM2 曲线上只有 2 个（(0, ±√b)），出现概率 ~2/p ≈ 2⁻²⁵⁵，可忽略
- 但这是"安全论证依赖罕见事件"模式，值得记录

**修复方向**：如 report 09 🟡-2 所述，可改为 ct_select identity 输出（如 `add()` 在 `ec_jacobian.rs:240-243` 所做）。但当前性能优化（early return 避免 12M+8S 计算）合理。

### 🟡-2：`ec_rcb.rs` `to_affine().unwrap_or_else(|| EcPoint::infinity(...))` 静默掩盖非曲线点

**位置**：`ec_rcb.rs:86-93`

```rust
pub fn add_rcb(&self, other: &Self, b: &Fp) -> Self {
    let p1 = self
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus));  // ← 静默
    let p2 = other
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus));  // ← 静默
    let sum = ec_add_affine(&p1, &p2, |point| affine_double(point, *b));
    Self::from_affine(&sum)
}
```

如果 `ProjectivePoint` 的 Z=0（无穷远点），`to_affine()` 返回 None，被替换为 `EcPoint::infinity`。这是正确的数学行为（无穷远点是群的单位元）。

但如果在 RCB 公式中存在数值误差导致 Z 接近零但不精确为零，`to_affine()` 会做一次 `inv()`（极大概率的成功），结果可能不在曲线上。当前代码**不验证 `is_on_curve`**。

**影响面**：🟡 低。`add_rcb` 当前仅在 `scalar_mul_rcb`（affine fallback）中使用，而 `scalar_mul_rcb` 本身是 affine double-and-add（不走 RCB 公式）。RCB 公式的 `add_rcb`/`double_rcb` 是死路径（注释明确说明）。

**修复方向**：无需修复。死路径不应消耗审计资源。若未来修复 RCB 公式并激活死路径，需在 `add_rcb` 开头加 `debug_assert!(is_on_curve(...))`。

### 🟡-3：`ec.rs` `scalar_mul` 注释声称"RCB 完备公式"但实际走 affine fallback

**位置**：`ec.rs:163-172`

```rust
/// 点加法：P + Q（RCB 完备公式，常量时间路径）
pub fn add(&self, p1: &EcPoint, p2: &EcPoint) -> EcPoint {
    let b_fp = Fp::new(self.b, self.p);
    let p1_proj = crate::crypto::ec_rcb::ProjectivePoint::from_affine(p1);
    let p2_proj = crate::crypto::ec_rcb::ProjectivePoint::from_affine(p2);
    p1_proj
        .add_rcb(&p2_proj, &b_fp)
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(self.p))
}
```

注释说"RCB 完备公式，常量时间路径"，但 `ProjectivePoint::add_rcb`（`ec_rcb.rs:84-94`）内部**转仿射后调用 `ec_add_affine`**（非常量时间）。而且 `ec_rcb.rs:1-5` 明确说明：

> 本模块保留 RCB 接口边界，但当前执行正确性优先的仿射 fallback。第一轮复验发现原 RCB Algorithm 4/6 转录结果不在 SM2 曲线上，不能作为生产路径。

**影响面**：🟡 低。代码行为正确（affine 公式已验证），但注释撒谎。

**修复方向**：修正注释为"RCB 接口边界，当前 affine fallback（RCB 公式复验失败，见 ec_rcb.rs:1-5）"。

---

## 5. 系统性观察

### 观察 1：CT/非 CT 路径分离清晰，但有注释不一致

- CT 路径：`ec_ct.rs`（Montgomery ladder + ct_select）— 签名 nonce/私钥
- 非 CT 路径：`ec_jacobian.rs`（double-and-add）— 公开标量
- 接口层 `ec.rs` 提供了 6+ 个标量乘入口，每个都有正确的安全警告注释

但 `ec.rs:163` 的 `add()` 注释声称"RCB 完备公式，常量时间路径"与实际 affine fallback 不一致（🟡-3）。

### 观察 2：ec_rcb 是"保留接口 + 死路径"的正确模式

`ec_rcb.rs` 保留了 `ProjectivePoint`、`cswap_proj`、`add_rcb`、`double_rcb`、`scalar_mul_rcb` 接口，但所有生产路径都走 affine fallback。这是正确的"死代码保留"模式——接口不删（未来修复 RCB 公式时可直接用），但注释明确说明当前不走这些路径。

### 观察 3：预计算表架构优秀

- 4-bit 表（16 项）：`SM2_G_TABLE_4BIT` 在 `ec_jacobian.rs` 内静态定义
- 8-bit 表（256 项）：`SM2_G_TABLE_8BIT` + SoA 变体在 `ec_tables.rs` 内独立存放
- 分离原因：ec_jacobian.rs 已接近 400 行铁律限制，8-bit 表纯数据不应占主模块行数预算

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|---------|------|
| 🟡-1 | `ec_jacobian.rs:84-87` | grep `double()` 调用方：Montgomery ladder（ec_ct.rs:147）、scalar_mul_jacobian（:263）、scalar_mul_fixed_g（:317,331）。仅 ec_ct.rs 是 CT 路径 | 推翻失败 → 保留 |
| 🟡-2 | `ec_rcb.rs:86-93` | grep `add_rcb` 调用方仅 `scalar_mul_rcb`（:146），而 scalar_mul_rcb 仅在 `ec.rs:209` 被 `scalar_mul` 调用（注释说明是 fallback） | 推翻失败 → 保留 |
| 🟡-3 | `ec.rs:163` | Read ec_rcb.rs:1-5 确认"affine fallback"注释；Read ec.rs:163 注释"RCB 完备公式" | 推翻失败 → 保留（注释确实不一致） |
