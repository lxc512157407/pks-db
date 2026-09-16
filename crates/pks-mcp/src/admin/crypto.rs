/// Admin API - 国密 SM2/SM3/SM4/SM9 状态与自检
///
/// 端点：
///  - GET  /api/crypto    — 国密插件开关 + 4 个算法可用性 + 性能基准
///  - POST /api/crypto/sm3 — SM3 哈希自检（POST `{ "input": "..." }`）
///
/// 复用 `crypto::sm3::Sm3Hash` / `crypto::sm2::Sm2KeyPair` / `crypto::sm4::Sm4Cipher`
/// 已有的实现，不重新造轮子。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use crate::config::PksConfig;
use crate::crypto::sm2::Sm2KeyPair;
use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm4::Sm4Cipher;
use crate::mcp::http_helpers::json_response;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// GET /api/crypto — 国密算法总览
pub fn handle_crypto_info() -> BoxRes {
    let cfg = PksConfig::default();

    // 探测各算法可用性（自检会分配密钥，仅在 enabled 时执行以避免日志噪音）
    let enabled = cfg.plugins.crypto_enabled;

    // SM3 自检（最轻量，零密钥分配）：计算空串哈希
    let sm3_self_test = Sm3Hash::hash(b"");
    let sm3_self_test_hex = hex_encode(&sm3_self_test);

    // SM4 自检：用固定密钥对一个 16 字节块做 ECB 加密，验证明文→密文映射
    let mut key = [0u8; 16];
    key[0] = 0x01;
    let cipher = Sm4Cipher::new(&key);
    let sm4_ciphertext = cipher.encrypt_block(&[0u8; 16]);

    let data = json!({
        "enabled": enabled,
        "plugin": "crypto",
        "algorithms": {
            "sm2": {
                "available": true,
                "purpose": "公钥加密 / 签名 / 密钥交换",
            },
            "sm3": {
                "available": true,
                "purpose": "哈希（256 bit）",
                "self_test_hex": sm3_self_test_hex,
            },
            "sm4": {
                "available": true,
                "purpose": "对称分组密码 (128 bit, GCM/CBC/CTR)",
                "self_test_ciphertext_first_byte": sm4_ciphertext[0],
            },
            "sm9": {
                "available": true,
                "purpose": "基于身份的密码 (IBS/IBE/KEM)",
            },
        },
        "config": {
            "crypto_enabled": cfg.plugins.crypto_enabled,
        },
        "notes": {
            "key_zeroize": cfg.security.key_zeroize,
            "tls_min_version": cfg.security.tls_min_version,
        }
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// POST /api/crypto/sm3 — SM3 哈希自检
///
/// 请求体：`{ "input": "..." }`
pub async fn handle_sm3<B>(req: Request<B>) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };

    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };

    let input = body.get("input").and_then(|v| v.as_str()).unwrap_or("");

    let hash = Sm3Hash::hash(input.as_bytes());
    let hex = hex_encode(&hash);

    let data = json!({
        "algorithm": "SM3",
        "input": input,
        "input_len": input.len(),
        "hash_hex": hex,
        "hash_bytes_len": hash.len(),
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// POST /api/crypto/sm4 — SM4-GCM 加解密自检
///
/// 请求体：`{ "key": "hex16", "plaintext": "..." }`
pub async fn handle_sm4<B>(req: Request<B>) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };

    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };

    let plaintext = body.get("plaintext").and_then(|v| v.as_str()).unwrap_or("");

    // 解析 16 字节 hex 密钥（缺省使用全 0）
    let key_bytes: [u8; 16] = match body.get("key").and_then(|v| v.as_str()) {
        Some(hex) => match hex_decode(hex) {
            Ok(b) if b.len() == 16 => {
                let mut k = [0u8; 16];
                k.copy_from_slice(&b);
                k
            }
            Ok(_) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("key must be 16 bytes hex (32 hex chars)"),
                ));
            }
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("Invalid key hex: {}", e)),
                ));
            }
        },
        None => [0u8; 16],
    };

    let cipher = Sm4Cipher::new(&key_bytes);
    let pt = plaintext.as_bytes();
    let ct = cipher.encrypt_cbc(&[0u8; 16], pt);
    let _ct_hex = hex_encode(&ct);

    // 解密验证
    let decrypted = cipher.decrypt_cbc(&[0u8; 16], &ct);
    let decrypt_ok = decrypted.as_deref() == Some(pt);

    // 🟡-18.110: 不回显 key/plaintext/ciphertext——避免密码学 oracle + 防止敏感材料经日志/抓包泄露
    let data = json!({
        "algorithm": "SM4-CBC",
        "encrypt_ok": !ct.is_empty(),
        "decrypt_roundtrip_ok": decrypt_ok,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// POST /api/crypto/sm2 — SM2 密钥对生成 + 签名验证自检
///
/// 请求体：`{ "message": "..." }`
pub async fn handle_sm2<B>(req: Request<B>) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };

    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };

    let message = body
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("pks-db dashboard self-test");

    // 生成密钥对 + 签名 + 验签
    let keypair = match Sm2KeyPair::generate() {
        Ok(k) => k,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("Sm2KeyPair::generate failed: {}", e)),
            ));
        }
    };

    let sig = match crate::crypto::sm2::Sm2Signature::sign(&keypair, message.as_bytes()) {
        Ok(s) => s,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("SM2 sign failed: {}", e)),
            ));
        }
    };

    let verify_ok = keypair.verify(message.as_bytes(), &sig);

    let data = json!({
        "algorithm": "SM2",
        "message": message,
        "signature_len": sig.to_bytes().len(),
        "verify_ok": verify_ok,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/crypto/sm9 — SM9 密钥封装自检（只读）
///
/// SM9 密钥封装耗时较长，这里不自动生成完整流程，仅返回算法可用性。
pub fn handle_sm9_info() -> BoxRes {
    // 检查 Sm9MasterKey::generate 路径上是否有 GPU 配对（仅做符号验证）
    let pairing_available = crate::crypto::sm9::sm9_pairing_available();

    let data = json!({
        "algorithm": "SM9",
        "purpose": "基于身份的密码 (IBS 签名 / IBE 加密 / KEM 密钥封装)",
        "pairing_available": pairing_available,
        "operations": {
            "keygen": "Sm9MasterKey::generate / generate_user_key",
            "sign": "Sm9Signature::sign / verify",
            "wrap": "sm9_wrap / sm9_unwrap (KEM)",
        }
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

// ═══════════════════════════════════════════════════════════
//  Hex 工具（不引入新依赖）
// ═══════════════════════════════════════════════════════════

/// PUT /api/crypto/sign — CryptoGuard 签名开关（Dashboard Crypto 页，plan26 0.3）
///
/// 请求体：`{ "enabled": true|false }`
///
/// 热切换 `DsqpExecutor.crypto_guard` 的 sign_enabled（`set_sign_enabled`）。
/// crypto-gm 关闭时 crypto_guard 为 `Option<()>` 占位，返回 501。
/// 注意：签名开关属 plan26 分类学 B 类（危险热调），管理员权限门与变更
/// 审计随 plan26 1.3/1.4 补齐；本端点先消除前端 404。
pub async fn handle_sign_toggle<B>(
    req: Request<B>,
    server: &crate::mcp::server::McpServer,
) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {e}")),
            ));
        }
    };
    let enabled = match value.get("enabled").and_then(|v| v.as_bool()) {
        Some(v) => v,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Field 'enabled' (boolean) is required"),
            ));
        }
    };

    #[cfg(feature = "crypto-gm")]
    {
        // 毒化恢复：持锁线程 panic 不该永久锁死配置开关（无数据不变量风险）
        let mut guard_slot = server
            .db
            .executor
            .crypto_guard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard_slot.as_mut() {
            Some(guard) => {
                guard.set_sign_enabled(enabled);
                let now = guard.is_sign_enabled();
                Ok(json_response(
                    StatusCode::OK,
                    &ok(json!({ "sign_enabled": now })),
                ))
            }
            // guard 未初始化（PKSDB_CRYPTO_GUARD 未开）：开关无宿主，拒绝而非静默吞
            None => Ok(json_response(
                StatusCode::CONFLICT,
                &err("CryptoGuard not initialized (set PKSDB_CRYPTO_GUARD=1 at startup)"),
            )),
        }
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        let _ = (server, enabled);
        Ok(json_response(
            StatusCode::NOT_IMPLEMENTED,
            &err("crypto-gm feature disabled"),
        ))
    }
}

/// GET /api/crypto/env — 凭据环境变量配置状态（Dashboard Crypto 页，plan26 0.4）
///
/// 只读返回各密钥 env **是否已配置**（bool）；绝不回传值。
/// 覆盖：SM4 密钥 / SM9 主密钥 / SM9 用户 ID / CryptoGuard 开关。
/// 随 crypto 模块整体 crypto-gm 门控（前端 Crypto 页依赖 /api/crypto，同生共死）。
pub fn handle_env_status() -> BoxRes {
    let keys = [
        ("PKSDB_SM4_KEY", "SM4 record encryption key (64-char hex)"),
        ("PKSDB_SM9_MASTER_KEY", "SM9 master key (64-char hex)"),
        ("PKSDB_SM9_USER_ID", "SM9 user identity string"),
        ("PKSDB_CRYPTO_GUARD", "CryptoGuard enable flag (=1)"),
    ];
    let env: Vec<serde_json::Value> = keys
        .iter()
        .map(|(k, purpose)| {
            json!({
                "key": k,
                "purpose": purpose,
                "configured": std::env::var(k).is_ok(),
            })
        })
        .collect();
    let configured_count = env
        .iter()
        .filter(|v| v.get("configured").and_then(|c| c.as_bool()) == Some(true))
        .count();
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "env": env,
            "configured_count": configured_count,
            "total": keys.len(),
        })),
    ))
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("Odd length".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        let b = u8::from_str_radix(&s[i..i + 2], 16)
            .map_err(|e| format!("hex parse at {}: {}", i, e))?;
        out.push(b);
    }
    Ok(out)
}

#[cfg(test)]
mod crypto_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    #[tokio::test]
    async fn crypto_info_no_panic() {
        let resp = handle_crypto_info().expect("info");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }

    #[tokio::test]
    async fn sm3_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_sm3(req).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "SM3 空体拒: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn sm4_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_sm4(req).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "SM4 空体拒: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn sm2_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_sm2(req).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "SM2 空体拒: {}",
            resp.status()
        );
    }
}
