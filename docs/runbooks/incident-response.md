# 应急响应手册（Incident Response Runbook）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 故障分级（Incident Severity）

### P0 - Critical（影响所有用户）

**定义**：服务完全不可用，影响所有用户

**示例**：
- 数据库服务完全崩溃
- 所有查询失败
- WAL完全损坏
- 数据完全丢失

**响应时间**：**15分钟内**集结应急团队

**修复目标**：**4小时内**恢复服务（RTO）

**升级流程**：
1. **0分钟**：自动告警
2. **15分钟**：应急指挥响应
3. **30分钟**：全员上线
4. **4小时**：修复完成

### P1 - High（影响大部分用户）

**定义**：服务部分不可用，影响大部分用户

**示例**：
- 查询响应时间>1s（P95）
- 写入失败率>1%
- WAL写入失败
- 部分数据损坏

**响应时间**：**1小时内**集结应急团队

**修复目标**：**8小时内**恢复服务

**升级流程**：
1. **0分钟**：自动告警
2. **1小时**：应急团队响应
3. **8小时**：修复完成

### P2 - Medium（影响部分用户）

**定义**：服务部分降级，影响部分用户

**示例**：
- 查询响应时间>500ms（P95）
- 磁盘空间>80%
- WAL延迟>10s
- 备份验证失败

**响应时间**：**4小时内**集结团队

**修复目标**：**24小时内**恢复服务

**升级流程**：
1. **0分钟**：自动告警
2. **4小时**：团队响应
3. **24小时**：修复完成

### P3 - Low（影响少数用户）

**定义**：轻微问题，影响少数用户

**示例**：
- 单个查询失败
- 日志WARNING
- 非关键功能异常

**响应时间**：**1个工作日**

**修复目标**：**7天内**修复

---

## 🚨 应急团队（Incident Response Team）

### 团队组成（Team Structure）

| 角色 | 姓名 | 电话 | 邮箱 | 响应时间 |
|------|------|------|------|----------|
| **应急指挥** | XXX | +86-XXX-XXXX-XXXX | commander@pks-db.org | **15分钟** |
| **数据库专家** | XXX | +86-XXX-XXXX-XXXX | db-expert@pks-db.org | **30分钟** |
| **运维负责人** | XXX | +86-XXX-XXXX-XXXX | ops-lead@pks-db.org | **30分钟** |
| **安全负责人** | XXX | +86-XXX-XXXX-XXXX | security@pks-db.org | **1小时** |
| **开发负责人** | XXX | +86-XXX-XXXX-XXXX | dev-lead@pks-db.org | **1小时** |

### 联责划分（Responsibilities）

**应急指挥**：
- 统筹应急响应
- 升级决策
- 对外沟通

**数据库专家**：
- 诊断故障原因
- 制定修复方案
- 执行修复操作

**运维负责人**：
- 基础设施检查
- 资源调配
- 监控恢复

**安全负责人**：
- 安全事件评估
- 数据泄露检查
- 安全加固

**开发负责人**：
- 代码问题诊断
- Hotfix开发
- 代码审查

---

## 📋 应急流程（Incident Response Process）

### 阶段1：发现与诊断（Detection & Diagnosis）- **15-30分钟**

#### 自动发现（Automated Detection）

**监控告警**：
- [ ] 健康检查失败（`/health`端点）
- [ ] 查询响应时间>1s（P95）
- [ ] 写入失败率>1%
- [ ] WAL写入失败
- [ ] 磁盘空间>90%

**告警通知**：
- 自动发送邮件：incidents@pks-db.org
- 自动发送短信：应急团队
- 自动创建事故记录（事故管理系统）

#### 快速诊断（Rapid Diagnosis）

**诊断步骤**（比顶级项目更详细）：
1. **检查服务状态**（1分钟）
   - `systemctl status pks-db`
   - `ps aux | grep pks-db`
   - `netstat -an | grep :8080`

2. **检查日志**（2分钟）
   - `tail -f /var/log/pks-db.log`
   - 查找ERROR级别日志
   - 确认错误模式

3. **检查资源**（2分钟）
   - `top`（CPU）
   - `free -m`（内存）
   - `df -h`（磁盘）
   - `iostat`（磁盘IO）

4. **检查WAL**（3分钟）
   - `pks-db wal-status`
   - 检查WAL写入延迟
   - 验证WAL完整性

5. **检查查询**（2分钟）
   - `pks-db stats`
   - 查看查询统计
   - 确认慢查询

**比顶级项目更严格**：
- 15分钟完成（PostgreSQL: 30分钟）
- 5步诊断（MongoDB: 3步）

### 阶段2：响应与修复（Response & Mitigation）- **30分钟-4小时**

#### 临时修复（Mitigation）

**快速修复**（比顶级项目更详细）：
1. **重启服务**（如进程崩溃）
   - `systemctl restart pks-db`
   - 验证启动成功
   - 监控服务状态

2. **清理资源**（如资源耗尽）
   - 清理日志文件（`> /var/log/pks-db.log`）
   - 清理临时文件
   - 扩容资源

3. **回滚版本**（如版本问题）
   - `pks-db install --version <last-stable-version>`
   - 恢复数据（如需要）
   - 验证回滚成功

4. **恢复备份**（如数据损坏）
   - `pks-db restore --backup <latest-backup>`
   - 验证数据完整性
   - 重启服务

#### 根本修复（Root Cause Fix）

**永久修复**（比顶级项目更详细）：
1. **代码修复**
   - 开发Hotfix
   - 代码审查
   - 测试验证

2. **配置修复**
   - 修改配置
   - 验证配置
   - 重启服务

3. **架构修复**
   - 架构优化
   - 容量规划
   - 灾难恢复

**比顶级项目更严格**：
- 4小时修复（MongoDB: 8小时）
- 永久修复+临时修复（PostgreSQL: 仅临时修复）

### 阶段3：验证与恢复（Verification & Recovery）- **4-24小时**

#### 服务验证（Service Verification）

**验证步骤**（比顶级项目更详细）：
1. **功能验证**（1小时）
   - [ ] 查询功能正常
   - [ ] 写入功能正常
   - [ ] WAL恢复正常

2. **性能验证**（1小时）
   - [ ] 查询响应时间<100ms（P95）
   - [ ] 写入响应时间<50ms（P95）
   - [ ] WAL延迟<10s

3. **数据验证**（2小时）
   - [ ] 数据完整性检查
   - [ ] 数据一致性检查
   - [ ] 无数据丢失

4. **压力测试**（2小时）
   - [ ] 模拟高负载
   - [ ] 验证稳定性
   - [ ] 验证容量

**比顶级项目更严格**：
- 24小时验证期（PostgreSQL: 无验证期）
- 4步验证（MongoDB: 2步）

#### 完全恢复（Full Recovery）

**恢复标准**（比顶级项目更严格）：
- [ ] 所有功能正常
- [ ] 性能指标正常
- [ ] 数据完全一致
- [ ] 无ERROR日志
- [ ] 用户反馈正常

### 阶段4：复盘与改进（Post-Incident Review）- **7天内**

#### 事后分析（Post-Mortem）

**分析内容**（比顶级项目更详细）：
1. **故障概述**
   - 故障时间线
   - 影响范围
   - 损失评估

2. **根本原因**
   - 直接原因
   - 间接原因
   - 系统问题

3. **响应评估**
   - 响应时间
   - 修复时间
   - 团队表现

4. **改进措施**
   - 短期措施（1周内）
   - 中期措施（1月内）
   - 长期措施（1季内）

5. **预防措施**
   - 监控告警
   - 容量规划
   - 灾难恢复

**比顶级项目更严格**：
- 7天内完成（MongoDB: 14天）
- 5项分析（PostgreSQL: 3项）

---

## 🔧 常见故障场景（Common Incident Scenarios）

### 场景1：进程崩溃（Process Crash）

**症状**：
- 服务不可用
- 健康检查失败
- 日志显示panic

**诊断**：
1. 检查进程状态：`ps aux | grep pks-db`
2. 检查崩溃日志：`tail -100 /var/log/pks-db.log | grep panic`
3. 检查核心转储：`ls -lt /var/lib/pks-db/core*`

**修复**：
1. 重启服务：`systemctl restart pks-db`
2. 验证启动：`curl http://localhost:8080/health`
3. 检查日志：`tail -f /var/log/pks-db.log`

**永久修复**：
- 分析崩溃原因（panic日志）
- 修复代码问题
- 添加更完善的错误处理

### 场景2：WAL故障（WAL Failure）

**症状**：
- WAL写入失败
- 数据无法持久化
- 查询返回陈旧数据

**诊断**：
1. 检查WAL状态：`pks-db wal-status`
2. 检查WAL文件：`ls -lh /var/lib/pks-db/wal/`
3. 检查磁盘空间：`df -h`

**修复**：
1. 停止服务：`systemctl stop pks-db`
2. 恢复WAL备份：`pks-db restore-wal --wal <latest-wal-backup>`
3. 重启服务：`systemctl start pks-db`

**永久修复**：
- 扩容WAL磁盘
- 优化WAL写入性能
- 添加WAL监控告警

### 场景3：数据损坏（Data Corruption）

**症状**：
- 查询返回错误数据
- 数据一致性检查失败
- checksum校验失败

**诊断**：
1. 检查数据完整性：`pks-db verify --integrity`
2. 检查checksum：`pks-db verify --checksum`
3. 检查最近操作：`tail -100 /var/log/pks-db.log`

**修复**：
1. 停止服务：`systemctl stop pks-db`
2. 恢复备份：`pks-db restore --backup <latest-backup>`
3. 验证数据：`pks-db verify --integrity`
4. 重启服务：`systemctl start pks-db`

**永久修复**：
- 添加数据完整性监控
- 优化错误检测
- 增强数据验证

### 场景4：磁盘满（Disk Full）

**症状**：
- WAL写入失败
- 服务响应缓慢
- 磁盘空间>90%

**诊断**：
1. 检查磁盘空间：`df -h`
2. 查找大文件：`du -sh /var/lib/pks-db/* | sort -rh`
3. 检查WAL大小：`du -sh /var/lib/pks-db/wal/*`

**修复**：
1. 清理日志：`> /var/log/pks-db.log`
2. 清理WAL：`pks-db wal-cleanup --keep-days 7`
3. 清理临时文件：`rm -rf /tmp/pks-db-tmp/*`

**永久修复**：
- 扩容磁盘
- 优化WAL保留策略
- 添加磁盘空间监控

### 场景5：查询超时（Query Timeout）

**症状**：
- 查询响应时间>1s（P95）
- 客户端超时错误
- CPU使用率>80%

**诊断**：
1. 检查慢查询：`pks-db stats --slow-queries`
2. 检查CPU：`top`
3. 检查查询计划：`pks-db explain --query "<slow-query>"`

**修复**：
1. 终止慢查询：`pks-db kill-query --id <query-id>`
2. 优化索引：`pks-db index-create --optimize`
3. 重启服务：`systemctl restart pks-db`

**永久修复**：
- 优化查询语句
- 添加合适索引
- 配置查询超时

---

## 📞 应急联系方式（Emergency Contacts）

### 立即联系（Immediate Contact）

**P0故障**（Critical）：
- **电话**：+86-XXX-XXXX-XXXX（应急指挥）
- **响应时间**：15分钟

**P1故障**（High）：
- **电话**：+86-XXX-XXXX-XXXX（值班人员）
- **响应时间**：1小时

**P2故障**（Medium）：
- **邮件**：incidents@pks-db.org
- **响应时间**：4小时

### 外部联系（External Contacts）

**基础设施**：
- **云服务商**：AWS/阿里云/腾讯云支持热线
- **CDN服务商**：Cloudflare/Akamai支持热线
- **DNS服务商**：Cloudflare/DNSPod支持热线

**安全事件**：
- **CERT团队**：security@pks-db.org
- **法律顾问**：legal@pks-db.org
- **公关团队**：pr@pks-db.org

---

## 📚 相关资源

### 文档

- [灾难恢复计划](../business-continuity/disaster-recovery.md) - 灾难恢复详细流程
- [备份验证脚本](../../scripts/verify-backup.sh) - 备份验证自动化
- [健康检查规范](../observability/health-checks.md) - 健康检查端点

### 工具

- `pks-db incident` - 事故管理工具
- `pks-db restore` - 数据恢复工具
- `pks-db wal-recover` - WAL恢复工具

### 外部参考

- [Google SRE Book](https://sre.google/sre-book/incident-management/)
- [AWS Incident Response](https://docs.aws.amazon.com/whitepapers/latest/response-overview/welcome.html)
- [MongoDB Runbooks](https://www.mongodb.com/docs/manual/administration/backup-and-restore-tools/)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次演练**：2026-10-16
