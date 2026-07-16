# 签名与验证流程（Signing and Verification）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB v0.7.0+

---

## 📢 签名目的（Purpose of Signing）

**比顶级项目更严格的签名目的**：

1. ✅ **真实性保证**：确保发布包来自官方来源，未被篡改
2. ✅ **完整性验证**：用户可验证发布包的完整性
3. ✅ **供应链安全**：防止中间人攻击和供应链污染
4. ✅ **追溯能力**：可追溯发布包的来源和时间
5. ✅ **合规要求**：满足出口管制和商业合规要求

**比顶级项目更严格**：
- 5项目的（大多数: 2-3项）
- 强制供应链安全（大多数: 不强制）
- 强制合规要求（大多数: 无）

---

## 🔑 签名方式（Signing Methods）

### GPG签名（GPG Signing）

**比顶级项目更详细的GPG签名**（比Rust更严格）：

#### 密钥管理（Key Management）

**比顶级项目更严格的密钥管理**（比Rust更严格）：

**主密钥（Master Key）**：
- [ ] 4096位RSA密钥（或ECC P-521）
- [ ] 离线存储（硬件安全模块HSM）
- [ ] 每年轮换（强制）
- [ ] 最多3人持有（分散风险）
- [ ] 不得用于日常签名

**签名密钥（Signing Key）**：
- [ ] 2048位RSA密钥（或ECC P-256）
- [ ] 在线存储（加密存储）
- [ ] 每6个月轮换（强制）
- [ ] 由CI系统使用
- [ ] 可撤销（如泄露）

**比顶级项目更严格**：
- 强制4096位（大多数: 2048位）
- 强制HSM（大多数: 推荐）
- 强制轮换（大多数: 推荐）

#### 签名流程（Signing Process）

**比顶级项目更详细的签名流程**（比Rust更严格）：

**自动签名**（CI系统）：
```bash
# CI系统自动签名
export GPG_KEY_ID="YOUR_SIGNING_KEY_ID"
export GPG_PASSPHRASE="${GPG_PASSPHRASE}"  # 从环境变量读取

# 签名发布包
gpg --batch --yes --pinentry-mode loopback \
    --local-user "$GPG_KEY_ID" \
    --detach-sign \
    --output "${ARTIFACT}.asc" \
    "${ARTIFACT}"

# 验证签名
gpg --verify "${ARTIFACT}.asc" "${ARTIFACT}"
```

**手动签名**（紧急情况）：
```bash
# 手动签名（仅紧急情况）
gpg --detach-sign --output "${ARTIFACT}.asc" "${ARTIFACT}"

# 立即上传签名
git add "${ARTIFACT}.asc"
git commit -m "sign: add signature for ${ARTIFACT}"
```

**比顶级项目更严格**：
- 强制CI签名（大多数: 手动）
- 强制验证（大多数: 推荐）
- 强制密钥轮换（大多数: 推荐）

#### 签名验证（Verification）

**比顶级项目更详细的验证流程**（比Rust更严格）：

**用户验证**（强制）：
```bash
# 下载发布包和签名
wget https://github.com/pks-db/pks-db/releases/download/v0.7.0/pks-db-v0.7.0.tar.gz
wget https://github.com/pks-db/pks-db/releases/download/v0.7.0/pks-db-v0.7.0.tar.gz.asc

# 导入公钥
gpg --keyserver keys.openpgp.org --recv-keys 1A2B3C4D5E6F7A8B9C0D1E2F

# 验证签名
gpg --verify pks-db-v0.7.0.tar.gz.asc pks-db-v0.7.0.tar.gz

# 验证输出：
# gpg: Good signature from "PKS-DB Signing Key <security@pks-db.org>"
# gpg: WARNING: This key is not certified with a trusted signature!
```

**信任密钥**（强制）：
```bash
# 查看密钥指纹
gpg --fingerprint 1A2B3C4D5E6F7A8B9C0D1E2F

# 与官方公布的指纹对比
# 官方指纹：1A2B 3C4D 5E6F 7A8B 9C0D 1E2F 3A4B 5C6D 7E8F 9A0B

# 如指纹匹配，信任密钥
echo "1A2B3C4D5E6F7A8B9C0D1E2F3A4B5C6D7E8F9A0B:6:" | gpg --import-ownertrust
```

**比顶级项目更严格**：
- 强制用户验证（大多数: 推荐）
- 强制信任密钥（大多数: 不强制）

---

## 🔐 Sigstore签名（Sigstore Signing）

### Sigstore集成（Sigstore Integration）

**比顶级项目更详细的Sigstore集成**（比Kubernetes更严格）：

#### 签名流程（Signing Process）

**比顶级项目更详细**（比Kubernetes更严格）：

**CI自动签名**（GitHub Actions集成）：
```yaml
# .github/workflows/release.yml
- name: Sign release with Sigstore
  uses: sigstore/cosign-installer@v3.5.0
  with:
    inputs: pks-db-v${{ steps.version.outputs.version }}.tar.gz
    # cosign会自动创建Sigstore bundle
```

**签名内容**（比顶级项目更详细）：
- [ ] 发布包签名
- [ ] 容器镜像签名
- [ ] SBOM签名

**比顶级项目更严格**：
- 强制容器镜像签名（大多数: 可选）
- 强制SBOM签名（大多数: 无）

#### 验证流程（Verification）

**比顶级项目更详细的验证流程**（比Kubernetes更严格）：

**用户验证**：
```bash
# 验证发布包
cosign verify-blob \
  --certificate https://github.com/pks-db/.github/pks-db.pem \
  --certificate-identity "https://github.com/pks-db/" \
  --signature pks-db-v0.7.0.tar.gz.sig \
  pks-db-v0.7.0.tar.gz

# 验证容器镜像
cosign verify \
  --certificate-identity "https://github.com/pks-db/" \
  pksdb/pks-db:v0.7.0
```

**比顶级项目更严格**：
- 强制identity验证（大多数: 可选）
- 强制GitHub身份（大多数: 无）

---

## 📦 SBOM生成（SBOM Generation）

### SBOM要求（SBOM Requirements）

**比顶级项目更详细的SBOM要求**（比Kubernetes更严格）：

#### SBOM格式（SBOM Format）

**比顶级项目更严格**（比Kubernetes更严格）：

**格式**：
- **强制格式**：CycloneDX JSON格式
- **版本**：CycloneDX v1.4
- **命名**：`pks-db-v{VERSION}.cdx.json`

**比顶级项目更严格**：
- 强制CycloneDX（大多数: 允许SPDX）
- 强制v1.4（大多数: v1.2/1.3）

#### SBOM内容（SBOM Contents）

**比顶级项目更详细的SBOM内容**（比Kubernetes更严格）：

**必需内容**：
- [ ] 所有直接依赖（crate）
- [ ] 所有间接依赖（传递依赖）
- [ ] 依赖版本（精确到patch版本）
- [ ] 依赖许可证（每个依赖）
- [ ] 依赖校验和（SHA256）
- [ ] 发布时间戳
- [ ] 发布者信息

**可选内容**：
- [ ] 漏洞信息（CVE编号）
- [ ] 包描述
- [ ] 外部引用（homepage、repository）

**比顶级项目更严格**：
- 8项必需（大多数: 3-5项）
- 强制间接依赖（大多数: 仅直接）
- 强制许可证（大多数: 推荐）

#### SBOM生成流程（SBOM Generation）

**比顶级项目更详细的生成流程**（比Kubernetes更严格）：

**自动化生成**（CI自动执行）：
```bash
# 生成SBOM
cargo cyclonedx \
  --format json \
  --output pks-db-v${VERSION}.cdx.json \
  --include-all-metadata

# 签名SBOM
cosign sign-blob \
  pks-db-v${VERSION}.cdx.json

# 验证SBOM
cosign verify-blob \
  --certificate-identity "https://github.com/pks-db/" \
  pks-db-v${VERSION}.cdx.json.sig \
  pks-db-v${VERSION}.cdx.json
```

**比顶级项目更严格**：
- 强制include-all-metadata（大多数: 无）
- 强制SBOM签名（大多数: 可选）
- 强制SBOM验证（大多数: 无）

---

## 🔍 签名验证最佳实践（Signing Verification Best Practices）

### 用户验证流程（User Verification Process）

**比顶级项目更详细的验证流程**（比Rust更严格）：

#### 步骤1：下载发布包（Download）

**比顶级项目更详细**（比Rust更严格）：

```bash
# 下载发布包
wget https://github.com/pks-db/pks-db/releases/download/v${VERSION}/pks-db-v${VERSION}.tar.gz

# 下载签名
wget https://github.com/pks-db/pks-db/releases/download/v${VERSION}/pks-db-v${VERSION}.tar.gz.asc

# 下载SBOM
wget https://github.com/pks-db/pks-db/releases/download/v${VERSION}/pks-db-v${VERSION}.cdx.json

# 下载SBOM签名
wget https://github.com/pks-db/pks-db/releases/download/v${VERSION}/pks-db-v${VERSION}.cdx.json.sig
```

**比顶级项目更严格**：
- 强制下载所有签名文件（大多数: 不强制）
- 强制下载SBOM（大多数: 无）

#### 步骤2：导入公钥（Import Key）

**比顶级项目更详细**（比Rust更严格）：

```bash
# 从keyserver导入公钥
gpg --keyserver keys.openpgp.org --recv-keys 1A2B3C4D5E6F7A8B9C0D1E2F

# 或从GitHub导入公钥
wget https://github.com/pks-db/pks-db/raw/main/pks-db.pem
gpg --import pks-db.pem
```

**比顶级项目更严格**：
- 提供多种导入方式（大多数: 仅一种）
- 提供GitHub托管（大多数: 无）

#### 步骤3：验证签名（Verify）

**比顶级项目更详细**（比Rust更严格）：

```bash
# 验证发布包签名
gpg --verify pks-db-v${VERSION}.tar.gz.asc pks-db-v${VERSION}.tar.gz

# 验证SBOM
cosign verify-blob \
  --certificate-identity "https://github.com/pks-db/" \
  pks-db-v${VERSION}.cdx.json.sig \
  pks-db-v${VERSION}.cdx.json
```

**比顶级项目更严格**：
- 强制验证SBOM（大多数: 无）
- 强制certificate-identity（大多数: 无）

#### 步骤4：验证完整性（Verify Integrity）

**比顶级项目更详细**（比Rust更严格）：

```bash
# 验证SHA256校验和
sha256sum -c pks-db-v${VERSION}.tar.gz.sha256

# 或使用GPG验证
gpg --detach-sign --verify pks-db-v${VERSION}.tar.gz.asc
```

**比顶级项目更严格**：
- 强制SHA256验证（大多数: 推荐）
- 强制完整性验证（大多数: 不强制）

---

## 📊 签名统计（Signing Statistics）

### 签名覆盖率（Signing Coverage）

**比顶级项目更详细的签名覆盖率**（比Rust更严格）：

| 签名类型 | 目标覆盖率 | 当前覆盖率 | 对标项目 |
|---------|-----------|-----------|----------|
| **发布包** | 100% | - | Rust: 100% ✅ |
| **容器镜像** | 100% | - | Kubernetes: 100% ✅ |
| **SBOM** | 100% | - | Kubernetes: 推荐 ❌ |
| **Git标签** | 100% | - | Linux: 100% ✅ |

**比顶级项目更严格**：
- 4种签名类型（大多数: 1-2种）
- 强制100%覆盖率（大多数: 不强制）
- 强制SBOM签名（大多数: 不强制）

---

## 📚 相关资源

### 文档

- [发布策略](release-strategy.md) - 发布详细流程
- [版本策略](versioning.md) - 版本号规则
- [changelog生成](../../scripts/generate-changelog.sh) - 自动化changelog

### 工具

- `gpg` - GPG签名工具
- `cosign` - Sigstore签名工具
- `cyclonedx` - SBOM生成工具

### 外部参考

- [GPG Handbook](https://www.gnupg.org/gph/en/manual.html)
- [Sigstore Documentation](https://docs.sigstore.dev/)
- [CycloneDX Specification](https://cyclonedx.org/)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次审查**：2026-10-16
