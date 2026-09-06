# PQC 行业落地跟踪（Tongsuo / openHiTLS / rustls / BoringSSL / Cloudflare）

> Plan 17 §S17.1 动态情报文档，与 `standards.md` 同节奏季度复审。
> 铁律 11：标注 [实测] 的为本仓会话实际访问核验；[待验] 为转录待复验。

## 1. 与 PKS-DB 直接相关的三方库

| 项目 | PQC 状态 | 对本仓的意义 | URL | 核验 |
|---|---|---|---|---|
| **Tongsuo（铜锁）** | 已支持 SM2 + Kyber 混合（plan17 §7.4 立项调研结论） | S17.5 互通测试的首选对照实现 | https://github.com/Tongsuo-Project/Tongsuo | [待验]（需核对当前 release 的 SM2MLKEM768/draft 版本对齐度） |
| **openHiTLS** | PQC 路线图规划中（plan15 已用其 KAT 作黄金参考） | KAT 向量第二来源；若 openHiTLS 先落地 SM2MLKEM768 可作互通对象 | https://github.com/openHiTLS/openHiTLS | [待验] |

## 2. 云厂商部署（生态成熟度信号）

| 部署方 | 内容 | URL | 核验 |
|---|---|---|---|
| Cloudflare | 2024 起全量部署 X25519MLKEM768 混合 TLS | https://blog.cloudflare.com/pq-2024/ | [待验] |
| Chrome | X25519MLKEM768 默认启用 | https://blog.chromium.org/2023/08/protecting-chrome-traffic-with-hybrid.html | [待验] |
| AWS / BoringSSL | ML-KEM 混合 TLS 在役 | https://github.com/open-quantum-safe/openssl（OQS 对照） | [待验] |

## 3. Rust 生态（S17.3/S17.4 依赖候选）

| crate | 覆盖 | 风险（plan17 §3.2 评估表结论） | URL | 核验 |
|---|---|---|---|---|
| pqcrypto | ML-KEM/ML-DSA/SLH-DSA/Falcon 全覆盖 | C 绑定跨平台编译复杂（PQClean 后端） | https://crates.io/crates/pqcrypto | [待验]（S17.3 启动时评估当前版本与 FIPS 203 final 一致性） |
| pqc-kyber | 纯 Rust，ML-KEM 专精 | 无 Dilithium/ML-DSA | https://crates.io/crates/pqc-kyber | [待验] |

## 4. 复审记录

| 日期 | 变更 | 备注 |
|---|---|---|
| 2026-09-06 | 首建（S17.1）；骨架 + plan17 立项资料转录，全部 [待验] | 首个实测窗口只核验了 standards.md 的 2 个关键 URL；本表待下个网络窗口逐条复验后升级 |
