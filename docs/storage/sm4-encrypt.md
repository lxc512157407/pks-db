# SM4-GCM 信创加密

符合国密标准 GM/T 0009 的透明加密层。

**源码**: `crates/pks-crypto/src/crypto/sm4/gcm/`

## 密文格式

```
[nonce: 12 bytes][ciphertext: N bytes][tag: 16 bytes]
```

总开销：28 bytes/record

## 特性

- SM4-128 对称加密 + GCM 认证
- 防篡改（GCM tag）
- 随机 nonce（每次加密不同）
- 环境变量密钥管理（`PKSDB_SM4_KEY`）
- Tag bit 标记已加密记录
