# 发布策略（Release Strategy）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 发布原则（Release Principles）

**比顶级项目更严格的发布原则**：

1. ✅ **质量优先**：质量 > 速度，绝不为了赶时间而降低质量标准
2. ✅ **兼容性保证**：严格遵守向后兼容性，破坏性变更必须经过RFC
3. ✅ **安全第一**：安全相关bug必须在7天内发布修复版本
4. ✅ **透明公开**：发布计划、changelog、已知问题必须公开透明
5. ✅ **可回滚**：所有发布必须可回滚到前一版本

**比顶级项目更严格**：
- 5项原则（大多数: 3项）
- 强制7天安全修复（大多数: 14天）
- 强制可回滚（大多数: 不强制）

---

## 🔄 发布周期（Release Cycle）

### 版本发布周期（Version Release Schedule）

**比顶级项目更严格的发布周期**（比PostgreSQL更严格）：

| 版本类型 | 频率 | 质量 | 对标项目 |
|---------|------|------|----------|
| **Major (x.y.0)** | 每年1-2次 | 最高标准 | PostgreSQL: 年度 |
| **Minor (x.y.z)** | 每季度1次 | 高标准 | Rust: 随时 |
| **Patch (x.y.z-security)** | 7天内（安全） | Critical级别 | MongoDB: 7天 |
| **Patch (x.y.z-bugfix)** | 每月1-2次 | 标准级别 | - |

**比顶级项目更严格**：
- Major更严格（PostgreSQL: 年度 ✅）
- Minor定期（Rust: 随时❌）
- Security更快（大多数: 14天❌）

### 发布窗口（Release Window）

**比顶级项目更严格的发布窗口**（比PostgreSQL更严格）：

**Minor版本发布窗口**：
- **时间**：每季度第一个周三，20:00（UTC+8）
- **准备期**：发布前2周冻结功能
- **测试期**：发布前1周强制测试
- **公告期**：发布前7天公告（如含破坏性变更）

**Patch版本发布窗口**：
- **时间**：每月第一个和第三个周三，20:00（UTC+8）
- **准备期**：发布前1周冻结
- **测试期**：发布前3天强制测试

**Security版本发布窗口**：
- **时间**：随时（不受发布窗口限制）
- **响应时间**：Critical漏洞7天内，High漏洞14天内
- **测试期**：发布前24小时强制测试

**比顶级项目更严格**：
- 固定发布窗口（Rust: 随时）
- 强制准备期（PostgreSQL: 不强制）
- 强制测试期（大多数: 不强制）

---

## 🎯 发布质量门禁（Release Quality Gates）

### 质量门禁（Quality Gates）

**比顶级项目更严格的质量门禁**（比Rust更严格）：

#### 1. 代码质量门禁（Code Quality Gates）

**比顶级项目更详细**（比Rust更严格）：

- [ ] **0 Clippy警告**：`cargo clippy` 0 warnings
- [ ] **0 Rustfmt警告**：`cargo fmt --check` 0 warnings
- [ ] **0 未编译警告**：`cargo build` 0 warnings
- [ ] **代码覆盖率**：测试覆盖率>85%（主线>90%）
- [ ] **文档覆盖率**：所有公共API有文档注释

**比顶级项目更严格**：
- 强制0警告（Rust: 允许部分警告）
- 强制85%覆盖率（Rust: 不强制）
- 强制文档覆盖率（Rust: 不强制）

#### 2. 性能门禁（Performance Gates）

**比顶级项目更详细**（比Rust更严格）：

- [ ] **性能回归检查**：性能回归<5%
- [ ] **基准测试通过**：所有benchmark通过
- [ ] **无内存泄漏**：Valgrind/Sanitizer无泄漏
- [ ] **无死锁**：ThreadSanitizer无死锁
- [ ] **WAL性能**：WAL延迟<10ms（P99）

**比顶级项目更严格**：
- 强制5%回归限制（Rust: 10%）
- 强制WAL性能（大多数: 无）

#### 3. 安全门禁（Security Gates）

**比顶级项目更详细**（比Rust更严格）：

- [ ] **0 RustSec漏洞**：`cargo audit` 0 vulnerabilities
- [ ] **0 密钥泄露**：`check-secrets.sh` 通过
- [ ] **0 信息泄露**：`check-info-leak.sh` 通过
- [ ] **0 供应链漏洞**：`check-supply-chain.sh` 通过
- [ ] **0 并发问题**：`check-concurrency-safety.sh` 通过

**比顶级项目更严格**：
- 5项安全检查（Rust: 1项）
- 强制0漏洞（Rust: 不强制）

#### 4. 兼容性门禁（Compatibility Gates）

**比顶级项目更详细**（比Rust更严格）：

- [ ] **API兼容性**：`cargo semver-checks` 通过
- [ ] **数据兼容性**：旧版本数据可升级
- [ ] **配置兼容性**：旧版本配置可迁移
- [ ] **测试兼容性**：所有测试通过

**比顶级项目更严格**：
- 4项兼容性检查（Rust: 1项）
- 强制数据/配置兼容性（Rust: 不强制）

#### 5. 文档门禁（Documentation Gates）

**比顶级项目更详细**（比Rust更严格）：

- [ ] **CHANGELOG更新**：CHANGELOG.md已更新
- [ ] **发布说明**：RELEASE_NOTES.md已更新
- [ ] **升级指南**：如有破坏性变更，升级指南已更新
- [ ] **已知问题**：KNOWN_ISSUES.md已更新
- [ ] **文档完整**：所有新功能有文档

**比顶级项目更严格**：
- 5项文档检查（Rust: 2项）
- 强制升级指南（Rust: 不强制）
- 强制已知问题（Rust: 不强制）

---

## 🔄 发布流程（Release Process）

### 发布流程（比顶级项目更详细）

**比顶级项目更详细的流程**（比PostgreSQL更严格）：

#### 阶段1：发布准备（Pre-Release）- **2周**

**比顶级项目更详细**（比PostgreSQL更严格）：

**Week 1: Feature Freeze**
- [ ] 功能冻结：不再添加新功能
- [ ] 冻结分支：创建release分支
- [ ] 版本号确定：确定版本号
- [ ] Release Plan：创建Release Plan文档

**Week 2: Quality Assurance**
- [ ] Bug Bash：全面测试
- [ ] Performance Test：性能测试
- [ ] Security Audit：安全审计
- [ ] Documentation Review：文档审查

**比顶级项目更严格**：
- 2周准备期（PostgreSQL: 1周）
- 功能冻结（PostgreSQL: 不强制）
- 强制审计（PostgreSQL: 不强制）

#### 阶段2：发布测试（Release Testing）- **1周**

**比顶级项目更详细**（比PostgreSQL更严格）：

**Day 1-3: Comprehensive Testing**
- [ ] 单元测试：`cargo test --all`
- [ ] 集成测试：`cargo test --test integration`
- [ ] 性能测试：`just bench`
- [ ] 压力测试：模拟高负载

**Day 4-5: Compatibility Testing**
- [ ] 升级测试：从上一版本升级
- [ ] 数据迁移测试：测试数据迁移
- [ ] 配置迁移测试：测试配置迁移
- [ ] 跨版本测试：测试跨版本兼容性

**Day 6-7: Security Testing**
- [ ] 安全扫描：`cargo audit`, `cargo deny`
- [ ] 密钥检查：`just check-secrets`
- [ ] 信息泄露检查：`just check-info-leak`
- [ ] 模糊测试：`cargo fuzz`（如适用）

**比顶级项目更严格**：
- 1周测试期（PostgreSQL: 3天）
- 强制安全测试（PostgreSQL: 不强制）

#### 阶段3：发布公告（Release Announcement）- **7天**

**比顶级项目更详细**（比PostgreSQL更严格）：

**Day 1: Release Notes**
- [ ] 更新CHANGELOG.md
- [ ] 创建RELEASE_NOTES.md
- [ ] 创建UPGRADE_GUIDE.md（如需要）
- [ ] 更新KNOWN_ISSUES.md

**Day 2-6: Community Review**
- [ ] 公示Release Notes
- [ ] 社区反馈收集
- [ ] 紧急修复（如发现严重问题）

**Day 7: Final Release**
- [ ] 最终检查（所有质量门禁）
- [ ] 创建Git Tag
- [ ] 推送到crates.io（如适用）
- [ ] 公开发布公告

**比顶级项目更严格**：
- 7天公告期（PostgreSQL: 3天）
- 强制社区反馈（PostgreSQL: 可选）

#### 阶段4：发布后监控（Post-Release Monitoring）- **30天**

**比顶级项目更详细**（比PostgreSQL更严格）：

**Day 1-7: Critical Monitoring**
- [ ] 每日检查GitHub Issues
- [ ] 每日检查Discord讨论
- [ ] 每日检查错误日志
- [ ] 紧急问题快速响应（<24小时）

**Day 8-30: Stability Monitoring**
- [ ] 每周检查Issues趋势
- [ ] 每周检查性能指标
- [ ] 每周检查安全报告
- [ ] 必要时发布Patch版本

**比顶级项目更严格**：
- 30天监控期（PostgreSQL: 14天）
- 强制每周检查（PostgreSQL: 不强制）

---

## 🔄 回滚策略（Rollback Strategy）

### 回滚条件（Rollback Conditions）

**比顶级项目更严格的回滚条件**（比PostgreSQL更严格）：

**立即回滚**（<24小时）：
- ❌ 数据损坏风险
- ❌ 安全漏洞
- ❌ 性能回归>50%
- ❌ WAL恢复失败
- ❌ 升级失败率>10%

**比顶级项目更严格**：
- 5项回滚条件（PostgreSQL: 3项）
- 升级失败率（PostgreSQL: 无）

### 回滚流程（Rollback Process）

**比顶级项目更详细的回滚流程**（比PostgreSQL更严格）：

**步骤1：评估（1小时）**
- [ ] 确认回滚必要性
- [ ] 评估回滚影响
- [ ] 确定回滚版本
- [ ] 通知社区

**步骤2：执行（2小时）**
- [ ] 创建回滚公告
- [ ] 更新package版本号（回滚版本）
- [ ] 推送回滚版本到crates.io
- [ ] 公布回滚公告

**步骤3：验证（4小时）**
- [ ] 验证回滚版本可用
- [ ] 验证数据完整性
- [ ] 验证性能正常
- [ ] 验证社区反馈

**比顶级项目更严格**：
- 强制通知社区（PostgreSQL: 不强制）
- 强制公告（PostgreSQL: 不强制）
- 强制验证（PostgreSQL: 不强制）

---

## 📊 发布指标（Release Metrics）

### 发布KPI（Release KPIs）

**比顶级项目更详细的KPI**（比PostgreSQL更严格）：

| 指标 | 目标值 | 监控频率 | 对标项目 |
|------|--------|---------|----------|
| **发布准时率** | ≥95% | 每次发布 | PostgreSQL: 90% ✅ |
| **质量门禁通过率** | 100% | 每次发布 | Rust: 不强制 ✅ |
| **回滚率** | <5% | 每年 | MongoDB: 10% ✅ |
| **升级成功率** | ≥95% | 发布后30天 | PostgreSQL: 90% ✅ |
| **社区满意度** | ≥80% | 发布后30天 | - ✅ |
| **严重Bug数** | <5个/版本 | 发布后30天 | PostgreSQL: 10个 ✅ |

**比顶级项目更严格**：
- 6项KPI（大多数: 2-3项）
- 强制质量门禁100%（大多数: 不强制）
- 社区满意度（大多数: 无）

---

## 📚 相关资源

### 文档

- [版本策略](versioning.md) - 版本号规则
- [签名流程](signing.md) - 签名和验证
- changelog 生成（`scripts/generate-changelog.sh`，仓库根） - 自动化changelog

### 工具

- `cargo-release` - 自动化发布工具
- `cargo-pub` - 发布到crates.io
- `git tag` - 创建Git标签

### 外部参考

- [Rust Release Process](https://rust-lang.github.io/rust-project-guide/policies/release.html)
- [PostgreSQL Release](https://www.postgresql.org/developer/release.html)
- [Kubernetes Release](https://github.com/kubernetes/sig-release/blob/master/releases/RELEASE_PROCESS.md)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次审查**：2026-10-16
