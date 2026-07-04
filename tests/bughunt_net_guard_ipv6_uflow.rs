//! Bug Hunt: net_guard normalize_ipv6 usize 下溢
//!
//! 根因分析：
//! net_guard.rs normalize_ipv6 函数中：
//! ```rust
//! let missing_segments = 8 - (left_parts.len() + right_parts.len());
//! ```
//!
//! 如果 IPv6 地址有超过 8 个段（如 `1:2:3:4:5:6:7:8:9::`），
//! `usize` 减法会下溢，`missing_segments` 变成一个极大的数，
//! 导致后续循环尝试添加天文数字个零，可能造成 OOM 或 panic。
//!
//! 铁律 9: 真实诊断，不伪造 bug

use pks_db::net_guard::validate_safe_url;

#[cfg(test)]
mod ipv6_normalization_tests {
    use super::*;

    /// 测试：IPv6 超过 8 个段时的 usize 下溢（已修复）
    ///
    /// 输入 `http://[1:2:3:4:5:6:7:8:9::]/` 会导致 normalize_ipv6 中
    /// `8 - (9 + 0)` 下溢为 `usize::MAX - 8`，循环天文数字次。
    ///
    /// 修复：在计算 missing_segments 前检查总段数是否超过 8
    #[test]
    fn test_ipv6_too_many_segments() {
        // 这个 URL 有 9 个左侧段 + ::，超过 IPv6 的 8 段限制
        let url = "http://[1:2:3:4:5:6:7:8:9::]/";

        // 验证是否能正常处理（不应该 panic 或 OOM）
        let result = std::panic::catch_unwind(|| {
            validate_safe_url(url)
        });

        // 修复后应该能正常处理
        assert!(result.is_ok(), "normalize_ipv6 应该能正常处理超长 IPv6 段");
    }

    /// 测试：IPv6 右侧超过 8 个段（已修复）
    #[test]
    fn test_ipv6_too_many_right_segments() {
        let url = "http://[::1:2:3:4:5:6:7:8:9]/";

        let result = std::panic::catch_unwind(|| {
            validate_safe_url(url)
        });

        assert!(result.is_ok(), "normalize_ipv6 应该能正常处理超长右侧段");
    }

    /// 测试：IPv6 左右两侧都超长（已修复）
    #[test]
    fn test_ipv6_both_sides_too_long() {
        let url = "http://[1:2:3:4:5:6:7:8:9::a:b:c:d:e:f:g:h]/";

        let result = std::panic::catch_unwind(|| {
            validate_safe_url(url)
        });

        assert!(result.is_ok(), "normalize_ipv6 应该能正常处理双侧超长段");
    }

    /// 测试：正常 IPv6 地址应该正常工作
    #[test]
    fn test_normal_ipv6_works() {
        // 正常的 IPv6 地址
        let urls = vec![
            "http://[2001:4860:4860::8888]/",
            "http://[::1]/",
            "http://[::]/",
            "http://[2001:db8::1]/",
        ];

        for url in urls {
            let result = validate_safe_url(url);
            // 这些应该能正常处理（可能被拒绝为不安全，但不应该 panic）
            let _ = result;
        }
    }

    /// 测试：边界情况 - 恰好 8 个段
    #[test]
    fn test_ipv6_exactly_8_segments() {
        let url = "http://[1:2:3:4:5:6:7:8]/";

        let result = validate_safe_url(url);
        // 应该能正常处理
        let _ = result;
    }

    /// 测试：边界情况 - 7 个段 + ::
    #[test]
    fn test_ipv6_7_segments_with_double_colon() {
        let url = "http://[1:2:3:4:5:6:7::]/";

        let result = validate_safe_url(url);
        // 应该能正常处理
        let _ = result;
    }
}
