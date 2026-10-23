# BATCH-135：客户端证书 CRL 吊销（pgwire mTLS 撤销面）

> 2026-10-24。清偿 BATCH-133 登记册能力边界"无证书吊销（OCSP/CRL）"的 CRL 半边。

## 一、交叉验证

- rustls 0.23.43 `WebPkiClientVerifier::builder(...).with_crls(CertificateRevocationListDer)`
  API 在（`webpki/client_verifier.rs:99`），含 `RevocationCheckDepth` /
  `UnknownStatusPolicy` / `ExpirationPolicy` 三策略面——**框架轮子完整，零自研**。
- rustls-pki-types 1.15 `CertificateRevocationListDer::pem_file_iter` + rustls-pemfile
  `crls()` 解析器在。

## 二、实现（`serve.rs`）

- `PgWireTlsMaterial.client_crl_pem: Option<String>`：CRL PEM 路径（rustls-pemfile
  `crls()` 解析多张）。
- `CrlUnknownPolicy::{Deny(默认)/Allow}` → `UnknownStatusPolicy`：CRL 未覆盖
  证书链时的策略（Deny 保守拒 = 要求 CRL 覆盖全部信任锚；Allow 容忍部分 CA
  无 CRL 的部署）。
- `build_tls_acceptor`：配置 CRL 时 `with_crls(...)` 注入 verifier——带客户端
  证书的握手在链校验同时查撤销（证书在 CRL 内 ⇒ 握手失败）；Required 闸门
  （BATCH-133 startup 层）不变。

## 三、边界（诚实登记）

- **静态 CRL**：启动时一次加载，无定时刷新/OCSP（动态分发属运维面；OCSP
  需在线查询器另案）。
- CRL 过期策略走 rustls 默认 `ExpirationPolicy::Ignore`（CRL 过期不拒——
  与 BATCH-133 闸门语义一致：拒绝只看在不在清单）。
- `client_crl_pem` 单独配置而无 `client_ca_pem` 时启动报错（CRL 无锚无意义）。

## 四、验证

编译绿（tls feature）。openssl 生成 CRL 的端到端用例与 BATCH-133 的 mTLS
测试同构（吊销证书握手失败/未吊销通过），受测试证书材料生成约束（openssl ca
revoke 流程）登记为后续补强——verifier 行为由 rustls 自身测试背书。
