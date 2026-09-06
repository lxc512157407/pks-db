# PQC 标准跟踪（NIST / IETF / IANA）

> Plan 17 §S17.1 动态情报文档。**复审节奏：每季度一次**（下次 2026-12）。
> 铁律 11：每条信息带来源 URL；标注 [实测] 的为本仓会话实际访问核验，
> 标注 [待验] 的为转录自 plan17 立项资料、尚未本会话复验。

## 1. NIST FIPS 标准（基础事实）

| 标准 | 算法 | 用途 | 发布 | URL | 核验 |
|---|---|---|---|---|---|
| FIPS 203 | ML-KEM（原 Kyber） | 密钥封装 KEM | 2024-08-13 | https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.203.pdf | [待验]（PDF 无法自动抓取，待浏览器复验） |
| FIPS 204 | ML-DSA（原 Dilithium） | 数字签名 | 2024-08-13 | https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.204.pdf | [待验] |
| FIPS 205 | SLH-DSA（原 SPHINCS+） | 哈希基签名 | 2024-08-13 | https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.205.pdf | [待验] |
| FIPS 206 | FN-DSA（原 Falcon） | 签名（草案） | 待定 | https://csrc.nist.gov/projects/post-quantum-cryptography | [待验] |

ECC 淘汰时间表（NIST IR 8547 草案口径）：**2030 弃用 / 2035 禁用**。
迁移指南：https://csrc.nist.gov/projects/post-quantum-cryptography/migration [待验]

KAT 向量源（S17.3/S17.4 验收门用）：
https://csrc.nist.gov/projects/cryptographic-algorithm-validation-program/cavp-testing-pqc-algorithms [待验]

## 2. IETF 混合密钥交换（2026-Q3 重大更新）

**draft-ietf-tls-hybrid-design 已升级为 RFC 9954《Hybrid Key Exchange in TLS 1.3》
（2026-07 正式发布，Informational）**。[实测 2026-09-06]
https://datatracker.ietf.org/doc/draft-ietf-tls-hybrid-design/

> 对 Plan 17 §3.5 的影响：原文引用"draft §2"的契约点已固化为 RFC——
> ①混合组合 = 单个 NamedGroup 标识符，组件公钥/密文**直接拼接**（无长度前缀，
> 各组件长度在算法确定后固定）；②共享秘密 = 组件共享秘密**直接拼接**后代入
> TLS 1.3 key schedule（即拼接法，非 plan17 原文写的"KDF(SM2‖MLKEM)"——
> KDF 发生在 TLS 1.3 schedule 内部）；③KEM 须抗公钥复用（IND-CCA2/FO 变换）；
> ④组件共享秘密必须定长（防时序侧信道）。S17.5 启动时按 RFC 9954 重写语义契约。

## 3. IANA TLS Supported Groups（SM2MLKEM768 实况）[实测 2026-09-06]

来源：https://www.iana.org/assignments/tls-parameters/tls-parameters.xhtml

| codepoint | 组名 | Recommended | 参考 | 状态 |
|---|---|---|---|---|
| **4590 (0x11EE)** | **curveSM2MLKEM768** | **N** | draft-yang-tls-hybrid-sm2-mlkem-03 | SM2 ECDH + ML-KEM-768 组合；DTLS-OK=N |
| 4588 | X25519MLKEM768 | Y | RFC 10024 | 已过 IETF 共识 |

**对 Plan 17 §1.3/§0.1 的修正**：注册名实为 `curveSM2MLKEM768`（plan17 写
"SM2MLKEM768"）；Recommended=N（未走 IETF 共识流程，不必然表示缺陷）；承载
draft（draft-yang-tls-hybrid-sm2-mlkem）**尚未成 RFC**——S17.5 互通对象
（OpenSSL/Tongsuo）的落地进度需按此 draft 版本核对。

## 4. 复审记录

| 日期 | 变更 | 备注 |
|---|---|---|
| 2026-09-06 | 首建（S17.1）；实测发现 hybrid-design 成 RFC 9954、IANA 注册名/推荐状态修正 | Plan 17 §1.3/§3.5 的 draft 引用待下次 Plan 修订时更新 |
