# 压缩层接入（在 seal/open_value_bytes 内部，不走 pipeline）

## 决策依据

调研发现：
1. 项目已有现成的 lz4 压缩实现（`value_compress.rs`），基于 lz4_flex，防 OOM、有 magic 探测（0xFF），但当前没人用
2. pipeline 的 builder 顺序是反的（加密在前压缩在后，对密文压缩无效）——走 pipeline 反而是 bug
3. 最简单的接入：直接在 `seal_value_bytes`（先压缩再加密）和 `open_value_bytes`（先解密再解压）里加，所有 12 个调用点自动获得压缩能力

## 改动清单

### 1. `src/config/subconfigs.rs` — 新增压缩配置字段

在 `BitcaskConfig` 加 `enable_compression: bool`（默认 false）。不需要 `compression_algorithm`——当前只有 lz4 一种实现。

同步更新 `BitcaskConfigOverride`、`impl_override_apply!`、`apply_bitcask_env`。

### 2. `src/storage/bitcask_backend/secure.rs` — seal/open 叠加压缩

**seal_value_bytes**（写入：先压缩明文，再 seal 加密）：
```rust
fn seal_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
    // 先压缩明文（如果启用）
    let to_seal = if self.compression_enabled() {
        crate::storage::value_compress::compress(data)
    } else {
        data.to_vec()
    };
    // 再 seal（加密）
    let provider = self.secure_provider.read();
    match provider.as_deref() {
        Some(p) => seal_record(p, &to_seal),
        None => Ok(to_seal),
    }
}
```

**open_value_bytes**（读取：先 open 解密，再 decompress 解压）：
```rust
fn open_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
    let provider = self.secure_provider.read();
    let decrypted = open_record(provider.as_deref().map(...), data)?;
    // 再解压（如果启用且数据是压缩格式）
    if self.compression_enabled() {
        crate::storage::value_compress::decompress(&decrypted)
            .unwrap_or(decrypted)  // 解压失败返回解密后的原数据（兼容旧数据）
    } else {
        Ok(decrypted)
    }
}
```

**关键**：`decompress` 靠 magic 探测（首字节 0xFF = 压缩数据，否则原样返回），天然兼容旧数据混存。

### 3. 压缩开关存储

在 BitcaskBackend 加 `compression_enabled: AtomicBool` 字段（类似 secure_provider 的 RwLock，但 bool 用 AtomicBool 更轻量）。

StorageBackend trait 加 `set_compression(bool)` / `get_compression_enabled()`，BitcaskBackend 覆盖。

### 4. engine/config.rs 接线

`apply_config` 加 `self.storage.set_compression(config.bitcask.enable_compression)?`。
`export_config` 加 `config.bitcask.enable_compression = self.storage.get_compression_enabled()`。

### 5. 回归测试

- 三种组合往返测试：只压缩 / 只加密 / 压缩+加密
- 混存兼容测试：旧明文数据 + 新压缩数据共存
- 小数据不压缩（< 128B 透传）

## 不做的事

- **不**走 pipeline（pipeline builder 顺序反了，且不走 pipeline 已被证明更简单）
- **不**改 scan/update/get/insert 任何调用点（它们都经过 seal/open，自动获得压缩）
- **不**改 DirectIndex（压缩不影响 offset 语义）

## 风险与缓解

| 风险 | 缓解 |
|------|------|
| 旧数据混存 | decompress 靠 0xFF magic 探测，非压缩数据原样返回 |
| SecureRecord magic 与压缩 magic 冲突 | SECURE_MAGIC 首字节 0x50，COMPRESS_MAGIC 0xFF，不冲突 |
| scan_filtered_binary_impl | 已调 open_value_bytes，自动解压 |
| undo/recovery sealed bytes | 存的是磁盘原样字节，写回不需要解压 |