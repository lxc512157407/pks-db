# PKS-DB 项目支持指南

感谢你对 PKS-DB 的关注！本文档说明如何获得项目支持和参与社区讨论。

---

## 📋 快速索引

| 问题类型 | 推荐渠道 | 预期响应时间 |
|---------|---------|------------|
| 🐛 Bug 报告 | GitHub Issues | 48 小时内 |
| ✨ 功能请求 | GitHub Issues | 72 小时内 |
| ❓ 使用问题 | GitHub Discussions | 3-5 个工作日 |
| 🔒 安全漏洞 | security@pks-db.io | 24 小时内（严重漏洞） |
| 🏢 商业合作 | contact@pks-db.io | 3 个工作日内 |

---

## 🔍 使用前准备

### 1. 搜索现有资源
在提问之前，请先搜索以下资源，可能你的问题已经有了解答：

- 📖 **[官方文档](https://pointend.dev/pks-db)** - 完整的使用指南和 API 参考
- 🔍 **[FAQ](https://gitee.com/lxc.com/pks-db/blob/master/docs/faq.md)** - 常见问题解答
- 📝 **[GitHub Issues](https://gitee.com/lxc.com/pks-db/issues)** - 搜索是否已有类似问题
- 💬 **[GitHub Discussions](https://gitee.com/lxc.com/pks-db/discussions)** - 社区讨论记录

### 2. 检查版本兼容性
- 确认你使用的是最新的稳定版本
- 查看 [CHANGELOG.md](https://gitee.com/lxc.com/pks-db/blob/master/CHANGELOG.md) 了解版本变更

---

## 📝 如何正确提问

### Issue 提问规范

创建 Issue 时，请使用对应的模板并提供以下信息：

#### Bug 报告必须包含：
```
1. 环境信息
   - PKS-DB 版本
   - Rust 版本 (rustc --version)
   - 操作系统和版本
   - 启用的 features

2. 复现步骤
   - 最小可复现代码（尽量精简到 50 行以内）
   - 完整的错误日志和堆栈信息
   - 复现概率（必现 / 偶发）

3. 期望行为 vs 实际行为

4. 你尝试过的解决方案（如已尝试）
```

#### 功能请求建议包含：
```
1. 使用场景描述（你遇到了什么问题）
2. 期望的 API 设计或功能表现
3. 该功能的优先级（对你来说有多重要）
4. 你是否愿意贡献代码（可以帮忙！）
```

### 良好提问示例

✅ **好的提问方式**：
> **标题**：使用 `select` 操作查询时，`$gt` 过滤符在 i64 字段上返回空结果
>
> **环境**：
> - PKS-DB: v0.6.0
> - Rust: 1.80.0
> - OS: Windows 11
>
> **复现代码**：
> ```rust
> // 10 行可复现代码
> ```
>
> **错误**：返回空数组，无错误提示
>
> **期望**：应该返回 age > 25 的 3 条记录
>
> **已尝试**：
> - 用 `$gte` 测试，同样不行
> - 将 age 改为 i32 类型，问题依旧

❌ **避免这样提问**：
> "我的查询不工作，求助"
>
> （没有版本、没有代码、没有错误信息）

---

## 💬 GitHub Discussions 使用规范

Discussions 用于以下场景，**不应该创建 Issue**：

### ✅ 适合在 Discussions 的场景
- 🔧 架构设计讨论和最佳实践
- ❓ "如何实现 X" 的使用问题
- 💡 想法和创意（还没形成具体的功能提案）
- 📊 性能调优经验分享
- 🌐 多语言 SDK 交流
- 📚 文档改进建议

### ❌ 不适合在 Discussions 的场景
- 明确的 Bug（请提 Issue）
- 已经有明确方案的功能请求（请提 Issue）
- 安全漏洞（请私密报告）

### Discussion 分类

| 分类 | 用途 |
|------|------|
| **Q&A** | 使用问题求助 |
| **Ideas** | 创意和想法讨论 |
| **Show and tell** | 展示你用 PKS-DB 做的项目 |
| **Announcements** | 官方公告（仅维护者可发） |
| **General** | 其他一般性讨论 |

---

## 🔒 安全问题报告

**重要：不要在公开的 Issue/Discussion 中报告安全漏洞！**

安全漏洞请通过以下方式**私密报告**：

### 📧 安全邮箱
- **邮箱**：security@pks-db.io
- **主题格式**：`[Security Vulnerability] <漏洞简要描述>`
- **响应时间**：
  - 严重漏洞：24 小时内确认，7 天内修复
  - 一般问题：48 小时内确认，30 天内修复

### 报告内容建议包含：
1. 漏洞类型（缓冲区溢出、权限绕过、注入攻击等）
2. 完整的复现步骤和 PoC 代码
3. 受影响的版本范围
4. 可能的攻击场景
5. 你的修复建议（如有）

更多细节请参考 [安全政策](SECURITY.md)。

---

## 👥 社区行为准则

参与社区讨论时，请遵守我们的 [代码行为准则](CODE_OF_CONDUCT.md)：

- 友好且专业的交流
- 尊重不同的观点和经验
- 优雅地接受建设性批评
- 专注于对社区最有利的事情
- 对其他社区成员表示同理心

---

## 📞 商业与企业支持

对于企业用户，我们提供：

### 🏢 企业级支持
- SLA 保障的技术支持
- 7x24 小时紧急响应
- 专属技术顾问
- 定制化功能开发
- 现场部署支持

### 🤝 合作伙伴计划
- 技术合作
- 联合解决方案
- 品牌合作

**商业咨询**：contact@pks-db.io

---

## ⚠️ 不要这样做

为了保证社区的高效运转，请避免：

1. **不要重复发贴**：在多个地方发同样的问题不会得到更快的回答
2. **不要 @ 所有人**：除非是紧急的安全问题，否则不要 ping 大量维护者
3. **不要发" +1"或"我也遇到了"**：用 GitHub 的 👍 反应代替
4. **不要在旧的 Closed Issue 下追加新问题**：新开一个 Issue 引用旧的
5. **不要在 Issue 中问"有进展吗"**：维护者正在努力，有进展会更新

---

## 🎯 贡献者支持

如果你想为 PKS-DB 贡献代码，以下资源可以帮助你：

- 📖 [CONTRIBUTING.md](https://gitee.com/lxc.com/pks-db/blob/master/CONTRIBUTING.md) - 完整的贡献指南
- 🏷️ **good first issue** 标签 - 适合新手的入门任务
- 🏷️ **help wanted** 标签 - 需要社区帮助的任务

如果你在贡献过程中遇到问题：
1. 先搜索是否有类似的贡献者讨论
2. 在 Discussion 的 Q&A 分类下提问，标签 `contribution`
3. 也可以在对应 Issue 下提问

---

## 🌐 其他渠道

### 官方渠道
- 🌐 **官网**：https://pointend.dev/pks-db
- 📦 **crates.io**：https://crates.io/crates/pks-db
- 📚 **rustdoc**：https://docs.rs/pks-db

### 社区渠道（第三方维护）
- Discord 社区（规划中）
- 微信技术交流群（规划中）
- Rust 中文社区

---

## ⏱️ 响应时间说明

| 问题等级 | 响应时间 | 说明 |
|---------|---------|------|
| 🔴 严重安全漏洞 | 24 小时内 | 远程代码执行、数据泄露等 |
| 🟠 数据丢失 Bug | 48 小时内 | 导致数据损坏或丢失的严重 Bug |
| 🟡 一般 Bug | 3-5 个工作日 | 功能异常但有 workaround |
| 🟢 使用问题 | 3-7 个工作日 | 社区互助 + 维护者空闲时回答 |
| ✨ 功能请求 | 无保证 | 定期评审，纳入 Roadmap 讨论 |

---

## 📖 延伸阅读

- [CONTRIBUTING.md](https://gitee.com/lxc.com/pks-db/blob/master/CONTRIBUTING.md) - 贡献指南
- [CODE_OF_CONDUCT.md](https://gitee.com/lxc.com/pks-db/blob/master/docs/CODE_OF_CONDUCT.md) - 行为准则
- [SECURITY.md](https://gitee.com/lxc.com/pks-db/blob/master/docs/SECURITY.md) - 安全政策
- [FAQ.md](https://gitee.com/lxc.com/pks-db/blob/master/docs/faq.md) - 常见问题

---

> 本文件最后更新：2026 年 6 月
> 如有任何建议改进本支持指南，欢迎提交 PR！
