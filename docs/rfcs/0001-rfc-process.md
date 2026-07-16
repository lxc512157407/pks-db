# RFC流程（Request for Comments Process）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 RFC目的（Purpose of RFCs）

**比顶级项目更严格的RFC目标**：

1. ✅ **重大变更决策**：所有重大技术变更必须经过RFC流程
2. ✅ **社区参与**：鼓励社区参与决策，提高透明度
3. ✅ **质量保证**：充分讨论和审查，确保决策质量
4. ✅ **文档记录**：永久记录决策理由，便于未来参考

**适用范围**（比Rust更严格）：
- ✅ 所有API变更（public API）
- ✅ 所有架构变更
- ✅ 所有破坏性变更
- ✅ 所有性能重大变更（>10%影响）
- ✅ 所有安全相关变更
- ✅ 所有协议变更
- ⚠️ 简单bug修复不需要RFC
- ⚠️ 文档更新不需要RFC

**比Rust更严格**：
- 性能变更也需RFC（Rust: 不需要）
- 安全变更强制RFC（Rust: 建议）

---

## 🔄 RFC流程（RFC Process）

### 阶段1：Pre-RFC阶段（Pre-Draft）- **比Rust更详细**

#### 1.1 构思阶段（Ideation）

**目的**：初步构思，收集反馈

**渠道**（比Rust更多）：
- GitHub Discussions: `https://github.com/pks-db/pks-db/discussions`
- Discord频道: `#rfc-ideas`
- 邮件列表: rfc-ideas@pks-db.org

**要求**（比Rust更严格）：
- [ ] 提供问题背景
- [ ] 提供初步方案
- [ ] 说明影响范围
- [ ] 列出潜在风险

**比Rust更严格**：
- 强制影响范围分析（Rust: 可选）
- 强制风险分析（Rust: 可选）

#### 1.2 寻找Co-Authors（Finding Co-Authors）

**目的**：组建RFC团队，确保多样性

**要求**（比Rust更严格）：
- ✅ 至少1名Co-Author（Rust: 可选）
- ✅ 建议来自不同组织/背景
- ✅ 至少1名核心团队成员支持

**比Rust更严格**：
- 强制Co-Author（Rust: 可选）
- 强制核心团队支持（Rust: 不需要）

### 阶段2：RFC草案阶段（Draft）- **比Rust更详细**

#### 2.1 创建RFC Pull Request

**模板**（比Rust更详细）：

```markdown
# RFC: [简短标题]

**Status**: **Draft** | **Final** | **Rejected** | **Superseded**
**Authors**: @author1, @author2
**Created**: YYYY-MM-DD
**Last Updated**: YYYY-MM-DD
**RFC Number**: ####

## 📢 摘要（Summary）

简短描述RFC的目的和范围（2-3句话）。

## 🎯 动机（Motivation）

### 当前问题（Current Problem）

详细描述当前问题。

### 目标（Goals）

列出RFC希望达到的目标（3-5项）。

### 非目标（Non-Goals）

明确列出RFC不希望达成的内容（避免范围蔓延）。

## 📋 提案详情（Proposal）

### 技术方案（Technical Proposal）

详细描述技术方案。

### API变更（API Changes）

如果有API变更，提供具体示例。

### 性能影响（Performance Impact）

- [ ] 无性能影响
- [ ] 性能提升<5%
- [ ] 性能提升5-10%
- [ ] 性能提升>10%（需要详细性能分析）

### 安全影响（Security Impact）

- [ ] 无安全影响
- [ ] 安全提升（说明具体提升）
- [ ] 新增安全风险（说明缓解措施）

## ⚖️ 替代方案（Alternatives）

列出至少2个替代方案，并说明为何不采用。

## 📊 影响分析（Impact Analysis）

### 向后兼容性（Backwards Compatibility）

- [ ] 完全兼容
- [ ] 部分兼容（需要migration guide）
- [ ] 不兼容（需要breaking change）

### 依赖影响（Dependencies Impact）

- [ ] 无依赖影响
- [ ] 新增依赖
- [ ] 移除依赖
- [ ] 修改依赖版本

### 文档更新（Documentation Updates）

列出需要更新的文档。

## 🧪 测试计划（Testing Plan）

- [ ] 单元测试
- [ ] 集成测试
- [ ] 性能测试
- [ ] 压力测试
- [ ] 安全测试

## 📅 实施时间表（Implementation Timeline）

| 阶段 | 时间 | 负责人 |
|------|------|--------|
| 草案讨论 | 2周 | RFC作者 |
| 核心审查 | 1周 | 核心团队 |
| 最终批准 | 3天 | 项目负责人 |
| 实施开发 | 4-8周 | 实施者 |
| 测试验证 | 2周 | QA团队 |
| 发布上线 | 1周 | 发布负责人 |

## 🔗 相关链接（Related Links）

- [相关Issue](#)
- [相关讨论](#)
- [参考项目](#)
```

**比Rust更严格**：
- 强制性能影响分析（Rust: 可选）
- 强制安全影响分析（Rust: 可选）
- 强制测试计划（Rust: 可选）
- 强制实施时间表（Rust: 可选）

### 阶段3：RFC审查阶段（Review）- **比Rust更详细**

#### 3.1 社区审查（Community Review）

**审查期**（比Rust更短）：
- **最小审查期**：7天（Rust: 10天）
- **默认审查期**：14天（Rust: 21天）
- **复杂RFC审查期**：21天（Rust: 28天）

**比Rust更严格**：
- 审查期更短（更快决策）
- 强制社区反馈（至少5个回复）

**审查要求**（比Rust更严格）：
- [ ] 至少5个社区成员回复
- [ ] 至少2名核心团队成员审查
- [ ] 至少1名领域专家审查（如涉及密码学）
- [ ] 所有重大关切已解决

**比Rust更严格**：
- 强制5个回复（Rust: 3个）
- 强制领域专家审查（Rust: 不需要）

#### 3.2 核心团队审查（Core Team Review）

**审查标准**（比Rust更详细）：
1. ✅ **技术可行性**：方案技术上可行
2. ✅ **性能影响**：性能影响可接受
3. ✅ **安全影响**：无严重安全风险
4. ✅ **向后兼容**：兼容性策略合理
5. ✅ **实施复杂度**：实施复杂度可控
6. ✅ **维护成本**：长期维护成本可接受

**审查结果**：
- ✅ **批准**：RFC通过，可以实施
- ⚠️ **有条件批准**：需要修改后重新提交
- ❌ **拒绝**：RFC不通过，说明理由

**比Rust更严格**：
- 6项审查标准（Rust: 3项）
- 有条件批准（Rust: 只有批准/拒绝）

### 阶段4：RFC最终阶段（Finalization）- **比Rust更详细**

#### 4.1 最终批准（Final Approval）

**批准条件**（比Rust更严格）：
- [ ] 社区审查期已过
- [ ] 所有重大关切已解决
- [ ] 核心团队批准
- [ ] 实施时间表已确定
- [ ] 实施者已确定

**比Rust更严格**：
- 强制实施者确定（Rust: 不需要）
- 强制时间表确定（Rust: 不需要）

#### 4.2 RFC归档（RFC Archiving）

**归档要求**（比Rust更严格）：
- [ ] 更新RFC状态为"Final"
- [ ] 移动到`docs/rfcs/accepted/`目录
- [ ] 添加到CHANGELOG
- [ ] 通知社区（邮件/公告）

**比Rust更严格**：
- 强制CHANGELOG更新（Rust: 不需要）
- 强制社区通知（Rust: 可选）

---

## 📋 RFC模板（RFC Template）

### 最小RFC模板（Minimal Template）

```markdown
# RFC: [简短标题]

## 摘要

简短描述（2-3句话）。

## 动机

### 当前问题

描述当前问题。

### 目标

列出目标（3-5项）。

## 提案

描述技术方案。

## 影响

### 向后兼容性

- [ ] 兼容 / [ ] 不兼容

### 性能影响

- [ ] 无 / [ ] 有（说明）

## 时间表

| 阶段 | 时间 |
|------|------|
| 审查 | 2周 |
| 实施 | 4-8周 |
```

---

## 🎯 RFC状态（RFC Status）

### 状态定义（Status Definitions）

| 状态 | 说明 | 后续步骤 |
|------|------|----------|
| **Draft** | 草案，社区审查中 | 等待反馈 |
| **Active** | 活跃讨论，核心团队审查中 | 核心团队决定 |
| **Accepted** | 已接受，等待实施 | 分配实施者 |
| **Implemented** | 已实施，等待验证 | 验证通过后归档 |
| **Final** | 最终状态，已归档 | 归档到`docs/rfcs/accepted/` |
| **Rejected** | 已拒绝，不再讨论 | 归档到`docs/rfcs/rejected/` |
| **Superseded** | 已被新RFC取代 | 归档到`docs/rfcs/superseded/` |
| **Withdrawn** | 已撤回，作者取消 | 归档到`docs/rfcs/withdrawn/` |

**比Rust更严格**：
- Active状态（Rust: 没有）
- Implemented状态（Rust: 直接到Final）

---

## 📊 RFC统计（RFC Statistics）

### 当前RFC统计

| 状态 | 数量 | 占比 |
|------|------|------|
| Draft | - | -% |
| Active | - | -% |
| Accepted | - | -% |
| Implemented | - | -% |
| Final | - | -% |
| Rejected | - | -% |
| Superseded | - | -% |
| Withdrawn | - | -% |

**比Rust更严格**：
- 每季度发布RFC统计（Rust: 不发布）

---

## 📚 相关资源

### 文档

- [RFC模板](../docs/rfcs/0000-rfc-template.md) - RFC模板
- [已接受RFC](../docs/rfcs/accepted/) - 已接受RFC列表
- [已拒绝RFC](../docs/rfcs/rejected/) - 已拒绝RFC列表

### 工具

- `rfc-tool` - RFC管理工具
- `rfc-merge` - RFC合并工具

### 外部参考

- [Rust RFC Process](https://github.com/rust-lang/rfcs)
- [Kubernetes Enhancement Proposals](https://github.com/kubernetes/enhancements)
- [Python PEP Process](https://www.python.org/dev/peps/)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次审查**：2026-10-16
