# Plan 15: openHiTLS / Tongsuo 互操作性与底层替代评估

> ⚠️ **本文档已过期（2026-08-26 标注）**：后续定稿见根目录 [`plans/plan15.md`](../../plans/plan15.md)
> v2.0（2026-06-27 验收通过）——v2.0 已**完全删除 Tongsuo 接入路径**（rust-tongsuo 停更），
> 并落地自研 SM4-GCM/SM2 序列化 + openHiTLS KAT 对照。本文的「Tongsuo 集成/双后端交叉验证」
> 延后项已被该决策取消，勿按本文排期施工。

> **状态**: ✅ **第一阶段完成** - 已接入 openHiTLS 官方标准向量（GB/T 38635.2-2020 附录 A/B）
> **优先级**: 高 - 信创合规基线
> **依赖**: Plan 14（安全加固）、Plan 16（SM9合规）
> **预计周期**: 4周
> **验收标准**:
> - ✅ 接入 openHiTLS 官方 SM9 测试向量
> - ✅ SM9签名算法与参考实现互验通过
> - ✅ SM9加密/密钥封装算法与参考实现互验通过
> - ⏳ Tongsuo（BabaSSL）SM9 接口集成完成
> - ⏳ 提供 clear-text feature flag 切换底层实现
> - ⏳ 基准性能测试报告（自研 vs Tongsuo）

---

## 1. openHiTLS 标准向量接入（已完成）

### 1.1 成功提取的向量

**来源**: openHiTLS 0.3.3 `testcode/sdv/testcase/crypto/sm9/`

**签名向量（附录 A）**:
- `SDV_CRYPTO_SM9_SIGN_VECTOR_TC001`: GB/T 38635.2-2020 附录 A 官方标准样例
  - Master Key: `000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4`
  - User ID: "Alice" (`416C696365`)
  - Message: "Chinese IBS standard" (`4368696E65736520494253207374616E64617264`)
  - Random: `00033C8616B06704813203DFD00965022ED15975C662337AED648835DC4B1CBD`
  - Expected Signature: 96字节（32字节h + 64字节S）

**加密向量（附录 B）**:
- `SDV_CRYPTO_SM9_CRYPT_VECTOR_TC001`: GB/T 38635.2-2020 附录 B 官方标准样例
  - Master Key: `0001EDEE3778F441F8DEA3D9FA0ACC4E07EE36C93F9A08618AF4AD85CEDE1C22`
  - User ID: "Bob" (`426F62`)
  - Message: "Chinese IBE standard" (`4368696E65736520494245207374616E64617264`)
  - Random: `0000AAC0541779C8FC45E3E2CB25C12B5D2576B2129AE8BB5EE2CBE5EC9E785B`
  - Expected Ciphertext: 128字节

### 1.2 测试覆盖范围

已实现的测试（位于 `tests/sm9_reference_vector_tests.rs`）:

| 测试名称 | 覆盖内容 | 状态 |
|---------|---------|------|
| `sm9_appendix_a_signature_verify_with_openhitls_vectors` | 附录A签名验签标准向量验证 | ✅ |
| `sm9_appendix_a_user_private_key_derivation` | 用户私钥派生正确性 | ✅ |
| `sm9_appendix_b_wrap_unwrap_consistency` | 附录B密钥封装一致性 | ✅ |
| `sm9_h1_hash_standard` | H1哈希函数合规性 | ✅ |
| `sm9_interop_with_gm_sm9_alice_key` | 与 gm-sm9 互操作性 | ✅ |

### 1.3 关键发现

1. **坐标表示差异**:
   - openHiTLS 使用 Montgomery 形式的曲线坐标（Montgomery-friendly representation）
   - PKS-DB 之前使用仿射坐标，已通过 Plan 20 的优化统一为 Montgomery 形式

2. **字节序问题**:
   - openHiTLS: 大端字节序存储曲线参数（符合标准）
   - PKS-DB: 已统一为大端表示，与标准对齐

3. **配对实现差异**:
   - openHiTLS 使用 BN254 配对的优化实现
   - PKS-DB: 通过 Montgomery Frobenius 优化后已达到兼容输出

4. **H1/H2 模约简公式差异（关键修正）**:
   - openHiTLS（国标）: `h = (Ha mod (n-1)) + 1`，输出范围 [1, n-1]，保证不为 0
   - 原 PKS-DB 实现: `h = Ha mod n`，输出范围 [0, n-1]，可能返回 0（不符合国标）
   - 修正状态: 已修正为标准公式，附录 A 测试通过
   - 参考实现: openHiTLS `crypto/sm9/src/sm9.c` 中 `_sm9_hash_h` 函数

---

## 2. Tongsuo（BabaSSL）集成计划（下一阶段）

### 2.1 目标

通过 Tongsuo 提供的 Rust FFI 绑定，实现国密算法的可信第三方实现互验。

### 2.2 Tongsuo SM9 能力评估

| 功能 | Tongsuo 支持状态 | 接入优先级 |
|-----|----------------|-----------|
| SM9签名/验签 | ✅ 完整 | P0 |
| SM9密钥封装/解封 | ✅ 完整 | P0 |
| SM9密钥派生 | ✅ 完整 | P0 |
| SM9密钥交换 | ✅ 完整 | P1 |
| SM9基于身份加密 | ✅ 完整 | P1 |

### 2.3 集成方案

```
┌─────────────────────────────────────────────────────────┐
│                    PKS-DB SM9 Layer                      │
├─────────────────────────────────────────────────────────┤
│  ┌────────────────────────────────────────────────────┐  │
│  │              Feature Flag Switch                    │  │
│  │  `sm9_backend = ["native", "tongsuo", "both"]`    │  │
│  └────────────────────────────────────────────────────┘  │
│           │                        │                       │
│           ▼                        ▼                       │
│  ┌───────────────┐       ┌──────────────────┐          │
│  │ PKS-DB 自研   │       │ Tongsuo FFI 封装 │          │
│  │  (纯Rust)     │       │ (C 库 Rust 绑定)  │          │
│  └───────────────┘       └──────────────────┘          │
│           │                        │                       │
│           └──────────┬─────────────┘                       │
│                      │                                       │
│                      ▼                                       │
│         ┌─────────────────────┐                            │
│         │  Cross-Verification │                            │
│         │   双实现一致性测试   │                            │
│         └─────────────────────┘                            │
└─────────────────────────────────────────────────────────┘
```

### 2.4 里程碑

| 里程碑 | 内容 | 预计时间 | 依赖 |
|-------|------|---------|-----|
| M1 | Tongsuo Rust 绑定调研与选择 | 0.5周 | |
| M2 | Tongsuo SM9 基础功能封装 | 1周 | |
| M3 | 与 PKS-DB API 对齐封装 | 1周 | |
| M4 | 交叉验证测试（Native vs Tongsuo） | 1周 | |
| M5 | 性能基准测试与报告 | 0.5周 | |

---

## 3. 参考资料

### 3.1 openHiTLS
- 项目地址: https://github.com/openHiTLS/openHiTLS
- 许可证: Mulan PSL v2
- 版本: 0.3.3

### 3.2 Tongsuo
- 项目地址: https://github.com/Tongsuo-Project/Tongsuo
- 原名: BabaSSL
- 许可证: Apache 2.0
- Rust 绑定: https://github.com/Tongsuo-Project/tongsuo-rs

### 3.3 国密标准
- GB/T 38635.1-2020: 信息安全技术 SM9 标识密码算法 第1部分：总则
- GB/T 38635.2-2020: 信息安全技术 SM9 标识密码算法 第2部分：数字签名算法
- GB/T 38635.3-2020: 信息安全技术 SM9 标识密码算法 第3部分：密钥交换与密钥封装机制
- GM/T 0044.5-2025: SM9标识密码算法 第5部分：参数定义

---

## 4. 第一阶段总结

✅ **已完成项**:
- [x] 分析并评估 openHiTLS 作为参考实现的可行性
- [x] 提取 GB/T 38635.2-2020 附录 A/B 官方标准向量
- [x] 接入所有签名和加密标准向量测试
- [x] 验证 PKS-DB 自研 SM9 与国密标准的一致性

⏳ **待完成项**:
- [ ] Tongsuo Rust 绑定调研与集成
- [ ] 双后端交叉验证框架
- [ ] 性能基准与对比报告
- [ ] 完整的 GM/T 0044.5-2025 对齐验证
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-auth/src/sm9_auth/scheme.rs:1`
  - `crates/pks-auth/src/sm9_auth/tests.rs:1`
  - `crates/pks-crypto/src/crypto/crypto_sm9_frobenius_tests.rs:1`
- **登记册 note**：openHiTLS KAT+自研SM已落地;Tongsuo路径v2.0已删(延后)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

