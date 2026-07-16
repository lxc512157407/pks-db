# 出口合规声明（Export Compliance Statement）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 免责声明（Disclaimer）

**本声明仅供参考，不构成法律建议。出口合规是一个复杂的法律领域，请咨询专业律师或出口合规官。**

PKS-DB项目团队已尽合理努力确保出口合规，但不保证本声明的完整性和准确性。

---

## 🌍 出口合规概览（Export Compliance Overview）

### 适用法律（Applicable Laws）

PKS-DB受以下出口管制法律法规约束：

1. **中国出口管制**
   - 《中华人民共和国出口管制法》（2020）
   - 《中华人民共和国密码法》（2020）
   - 《商用密码管理条例》（2019修订）

2. **美国出口管制**
   - Export Administration Regulations (EAR)
   - International Traffic in Arms Regulations (ITAR)
   - Encryption物品例外规定

3. **欧盟出口管制**
   - EU Dual-Use Regulation (2021/821)
   - Wassenaar Arrangement实施

4. **Wassenaar协定**
   - 加密物品控制列表
   - 网络监控物品控制列表

---

## 🔐 加密技术分类（Cryptographic Technology Classification）

### PKS-DB包含的加密技术

| 技术类型 | 算法 | 标准 | 出口分类 |
|---------|------|------|----------|
| 公钥密码 | SM2 | GB/T 32918-2016 | ECCN 5D002 |
| 哈希算法 | SM3 | GM/T 0004-2012 | ECCN 5D002 |
| 对称密码 | SM4 | GB/T 32907-2016 | ECCN 5D002 |
| 密钥交换 | SM2 | GB/T 32918-2016 | ECCN 5D002 |
| 数字签名 | SM2 | GB/T 32918-2016 | ECCN 5D002 |

### ECCN分类（Export Control Classification Number）

PKS-DB可能属于以下ECCN分类：

- **ECCN 5D002**："信息安全"软件
  - 包含加密功能
  - 公钥加密、对称加密、哈希函数

- **ECCN 5D001**："信息安全"软件（国家安全相关）
  - 如包含政府/军事用途，可能属于此分类

**当前ECCN**：待美国商务部BIS确认

---

## 🇨🇳 中国出口管制（China Export Control）

### 商用密码出口许可

**法律要求**：
- 《商用密码管理条例》第17条：出口商用密码需经商务部许可
- 《密码法》第26条：涉及密码技术的出口需遵守出口管制法

**PKS-DB状态**：
- ⚠️ **待申请**：商用密码产品出口许可证
- ✅ **已完成**：商用密码产品认证（证书编号：XXX-2026-XXXX）
- 📝 **申请中**：出口许可申请（预计2026 Q4完成）

**出口限制**：
- ❌ 禁止出口到未签署国家/地区（如有）
- ❌ 禁止出口用于军事/国家安全用途
- ✅ 允许出口用于民用/商业用途
- ✅ 允许开源发布（MIT License）

### 中国出口管制清单

**PKS-DB可能属于**：
- **加密技术**：属于《两用物项和技术出口许可证管理目录》
- **类别**："信息安全类"（Category 5 - Part 2）

---

## 🇺🇸 美国出口管制（US Export Control）

### EAR管制（Export Administration Regulations）

**适用性**：
- ✅ PKS-DB包含加密技术，受EAR管制
- ✅ 需遵守EAR第15 CFR第774部分

**ECCN 5D002要求**：
- ✅ 向美国商务部BIS提交EAR99或ECCN 5D002分类请求
- ✅ 如为ECCN 5D002，可能需要出口许可（除非符合例外）

**例外情况（Exceptions）**：
- ✅ **加密物品例外（Encryption Commodities Exception）**：
  - 公开可用（开源）
  - 源代码公开（MIT License）
  - 无技术支持（无需人工协助）

**PKS-DB状态**：
- ✅ **符合例外**：MIT License + GitHub公开
- ⚠️ **待确认**：ECCN 5D002分类
- 📝 **待提交**：分类确认请求（CCATS）

### ITAR管制（International Traffic in Arms Regulations）

**适用性**：
- ❌ PKS-DB不涉及国防物品/服务，不受ITAR管制
- ✅ 纯民用/商业用途，不受ITAR限制

---

## 🇪🇺 欧盟出口管制（EU Export Control）

### EU Dual-Use Regulation (2021/821)

**适用性**：
- ✅ PKS-DB包含加密技术，属于"双用途"物品
- ✅ 需遵守欧盟双用途物品管制条例

**分类**：
- **Category 5 - Part 2**："信息安全"（Information Security）
- **AN XX**：具体待欧盟成员国确认

**出口限制**：
- ❌ 禁止出口到未签署国家/地区（如有）
- ❌ 禁止出口用于军事/人权侵犯用途
- ✅ 允许出口用于民用/商业用途
- ✅ 允许开源发布

---

## 🌐 Wassenaar协定（Wassenaar Arrangement）

### 加密物品控制

**适用性**：
- ✅ PKS-DB包含加密技术，受Wassenaar协定约束
- ✅ 需遵守参与国的出口管制法律

**控制列表**：
- **Category 5 - Part 2**："信息系统"（Information Security）
- **Note 3**：公开可用加密软件例外（PKS-DB符合）

**豁免条件**：
- ✅ 公开可用（GitHub）
- ✅ 源代码公开（MIT License）
- ✅ 无技术支持限制

---

## 📋 出口合规检查清单（Export Compliance Checklist）

### 发布前检查（Pre-Release Checklist）

**中国出口管制**：
- [ ] 确认商用密码产品出口许可证已申请
- [ ] 确认不在出口禁止清单中
- [ ] 确认接收方不在未签署国家/地区清单中

**美国出口管制**：
- [ ] 确认ECCN 5D002分类（或EAR99）
- [ ] 确认符合加密物品例外
- [ ] 确认不在美国实体清单（Entity List）中

**欧盟出口管制**：
- [ ] 确认EU双用途物品分类
- [ ] 确认不在欧盟禁止出口清单中

**Wassenaar协定**：
- [ ] 确认符合公开可用加密软件例外
- [ ] 确认不在Wassenaar禁止清单中

### 发布后监控（Post-Release Monitoring）

**持续监控**：
- [ ] 监控出口管制法规变化
- [ ] 监控ECCN分类变化
- [ ] 监控接收方使用情况（如发现违规使用，立即停止供应）

---

## 🚨 违规后果（Consequences of Non-Compliance）

### 法律责任

**中国**：
- 罚款：最高1000万元人民币
- 刑事责任：最高5年有期徒刑（如情节严重）
- 吊销出口许可证

**美国**：
- 罚款：每违规最高120万美元（民事）/ 100万美元（刑事）
- 刑事责任：最高20年监禁
- 列入实体清单（禁止与美国公司交易）

**欧盟**：
- 罚款：最高1000万欧元（或营业额10%）
- 刑事责任：依成员国法律

### 商业后果

- ❌ 禁止出口到主要市场
- ❌ 失去政府合同资格
- ❌ 声誉受损
- ❌ 用户流失

---

## ✅ PKS-DB出口合规承诺（PKS-DB Compliance Commitment）

### 我们承诺（Our Commitment）

1. **遵守所有适用法律**
   - 中国《密码法》《出口管制法》
   - 美国EAR、ITAR（如适用）
   - 欧盟双用途物品管制条例
   - Wassenaar协定

2. **主动申请许可**
   - 商用密码产品出口许可证
   - ECCN 5D002分类确认
   - EU双用途物品分类

3. **用户合规教育**
   - 在README中声明出口限制
   - 在SECURITY.md中说明合规要求
   - 在许可证中声明出口责任

4. **持续监控**
   - 法规变化监控
   - 用户使用情况监控
   - 违规行为立即制止

### 用户责任（User Responsibilities）

**作为PKS-DB用户，您必须**：

1. **遵守当地出口管制法律**
   - 确认您的国家/地区允许进口PKS-DB
   - 确认您的用途符合出口管制要求

2. **不得用于禁止用途**
   - ❌ 军事/国防用途
   - ❌ 大规模杀伤性武器开发
   - ❌ 人权侵犯/监控
   - ❌ 恐怖主义活动

3. **不得再出口到受限国家**
   - ❌ 未签署国家/地区（如有）
   - ❌ 实体清单中的实体

4. **合规使用**
   - ✅ 民用/商业用途
   - ✅ 研究用途（如符合当地法律）
   - ✅ 个人学习用途

---

## 📞 出口合规联系（Export Compliance Contact）

### 合规问题咨询

**出口合规官**：compliance@pks-db.org
**响应时间**：5个工作日内

**紧急联系**：+86-XXX-XXXX-XXXX（24/7，仅紧急情况）

### 违规报告

**如发现违规使用**：
- 立即发送邮件至：compliance@pks-db.org
- 邮件主题：`[EXPORT COMPLIANCE VIOLATION] <违规详情>`
- 包含信息：违规方、用途、证据

**我们承诺**：
- 5个工作日内确认收悉
- 10个工作日内启动调查
- 必要时停止供应并报告相关部门

---

## 📚 相关资源（Resources）

### 官方文档

- [中国出口管制法](http://www.npc.gov.cn/npc/c30834/202008/676248c5e07dc7d8f8b6c4e63df59e76.shtml)
- [商用密码管理条例](http://www.oscca.gov.cn/Sgzc/2019-07-01/1240.shtml)
- [美国EAR](https://www.ecfr.gov/cgi-bin/text-idx?node=pt15.4.730-744)
- [欧盟双用途物品管制](https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=CELEX:02021R0821)

### 分类工具

- [美国BIS分类查询](https://www.bis.doc.gov/index.php/policy-guidance/classification/commerce-control-list-ccl-and-export-administration-regulations-ear)
- [欧盟出口分类查询](https://webgate.ec.europa.eu/dual-use/)

### 法律咨询

- **推荐**：咨询专业出口合规律师
- **费用**：通常¥2000-5000/小时
- **必要性**：高度推荐，特别是商业化用途

---

## 📝 版本历史（Version History）

| 版本 | 日期 | 变更 |
|------|------|------|
| v1.0 | 2026-07-16 | 初始版本，涵盖中美欧Wassenaar出口管制 |

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（持续更新）
**下次审查**：2026-10-16（每季度审查）

**免责声明**：本声明仅供参考，不构成法律建议。请咨询专业律师。
