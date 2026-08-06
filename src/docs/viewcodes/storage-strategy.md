# storage/storage_strategy 审核报告

审核日期: 2026-08-07
模块: `src/storage/storage_strategy/` (2 files, ~380 lines)

## 模块概览

自适应存储策略：根据设备能力（CPU/内存/存储类型）自动选择 Embedded/Standard/Server 配置。

| 文件 | 行数 | 职责 |
|------|------|------|
| mod.rs | 18 | 模块声明 + 重导出 |
| profile.rs | 380 | `StorageProfile` + `DeviceCapabilities` + 平台检测 |

## 🔴/🟠/🟡 发现

无显著发现。

## 确认无问题的设计

| 设计点 | 结论 |
|--------|------|
| `classify_profile` 分级逻辑 | ✅ 正确，SdCard→Embedded, Nvme+4C+8G→Server, 其余 Standard |
| `total_memory_mb` Windows FFI (`GlobalMemoryStatusEx`) | ✅ 正确，🟠-8 修复已应用 |
| `detect_storage_type` Windows 注册表扫描 | ✅ 正确，`SCSI\Enum` 枚举 NVMe 控制器 |
| `GLOBAL_CONFIG` `OnceLock` 单例 | ✅ 正确，`get_or_init` 线程安全 |
| `set_global_config` panic on double-init | ✅ 正确，测试用 API |
| `#[cfg]` 平台分支 | ✅ 正确，Linux/Windows/其他 三路 |

## 边界说明

- `profile.rs:337` `let _ = Hkey(std::ptr::null_mut());` — `Hkey` 零大小包装类型仅用于消除 `#[repr(C)]` 未使用警告，属于风格遗留，无害
- `detect_storage_type_windows` 若注册表不可读，返回 `None` → 调用方 fallback `SataSSD`（保守分类，安全）
- Linux `/sys/block` 枚举忽略 `loop`/`dm-*` 虚拟设备，仅看 `mmcblk`/`nvme`/`sd`/`vd` — 合理

## 测试覆盖

无单元测试（依赖平台 FFI，测试价值低）。

## 总结

该模块为平台检测 + 配置选择，代码整洁，FFI 边界正确，无逻辑风险。

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验范围**: 本报告全部设计点 + 生产接线状态
- **结论**: 全部确认有效：
  - `classify_profile` 分级 → `profile.rs` Read 确认 SdCard→Embedded, Nvme+4C+8G→Server
  - `global_config()` 生产接线 → `value_compress.rs:17,39` + `gc_worker/tests_*.rs` 确认
  - `detect_storage_type_windows` 注册表扫描 → Read 确认 `SCSI\Enum` 枚举
  - Linux `/sys/block` 过滤 → Read 确认忽略 loop/dm-*
- **覆盖状态**: 所有生产调用方经 `grep -rn` 全仓排除 `_tests.rs` 验证
