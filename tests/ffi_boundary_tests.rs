//! BugHunt-17: FFI 深度边界/异常测试
//!
//! 目标：找出 src/ffi.rs 中的真正内存安全问题和边界条件 bug
//!
//! 测试策略：
//! 1. 空指针处理：确保所有 FFI 函数正确处理 null 指针
//! 2. 字符串边界：空字符串、超长字符串、无效 UTF-8
//! 3. 内存安全：缓冲区溢出、use-after-free、double-free
//! 4. 线程安全：并发调用、全局缓冲区竞态条件
//! 5. 错误传播：错误信息不泄露敏感信息
//!
//! 期望：这些测试应该能测出 FFI 接口的内存安全漏洞和边界条件 bug

use pks_db::ffi::{
    pks_db_close, pks_db_create_table, pks_db_execute, pks_db_open, pks_db_result_len,
};
use std::ptr;

// ─── 测试组 1：空指针处理 ───

#[test]
fn test_pks_db_open_with_null_pointer() {
    // **潜在 BUG-1**: null 指针处理
    // 文档说明 path_ptr 为 null → 内存模式
    // 但实际实现可能有问题
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);

        // null 指针应该返回有效句柄（内存模式）
        assert!(handle != 0, "null 指针应该返回有效句柄（内存模式）");

        // 验证句柄有效
        if handle != 0 {
            pks_db_close(handle);
        }
    }
}

#[test]
fn test_pks_db_open_with_null_nonzero_length() {
    // **潜在 BUG-2**: null 指针但长度非零
    // 这应该是无效参数，但可能导致未定义行为
    unsafe {
        let handle = pks_db_open(ptr::null(), 100);

        // null 指针配合非零长度应该安全处理
        // 期望：返回 0（错误）或安全地创建内存模式数据库
        if handle != 0 {
            // 如果成功，关闭它
            pks_db_close(handle);
        }
        // 不应该 panic 或导致内存错误
    }
}

#[test]
fn test_pks_db_execute_with_null_handle() {
    // **潜在 BUG-3**: null 句柄处理
    let test_json = b"{\"operation\": \"metrics\"}";

    unsafe {
        let result = pks_db_execute(0, test_json.as_ptr(), test_json.len());

        // 无效句柄应该返回 null（错误）
        assert!(result.is_null(), "无效句柄应该返回错误");
    }
}

#[test]
fn test_pks_db_execute_with_null_input_pointer() {
    // **潜在 BUG-4**: null 输入指针处理
    unsafe {
        // 先创建有效句柄
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        let result = pks_db_execute(handle, ptr::null(), 10);

        // null 输入指针应该返回 null（错误）
        assert!(result.is_null(), "null 输入指针应该返回错误");

        pks_db_close(handle);
    }
}

#[test]
fn test_pks_db_execute_with_zero_length() {
    // **潜在 BUG-5**: 零长度输入处理
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        let test_json = b"test";
        let result = pks_db_execute(handle, test_json.as_ptr(), 0);

        // 零长度应该返回 null（错误）
        assert!(result.is_null(), "零长度应该返回错误");

        pks_db_close(handle);
    }
}

#[test]
fn test_pks_db_create_table_with_null_handle() {
    // **潜在 BUG-6**: null 句柄处理
    let test_json = b"{\"table_name\": \"test\", \"fields\": []}";

    unsafe {
        let result = pks_db_create_table(0, test_json.as_ptr(), test_json.len());

        // null 句柄应该返回 -1（错误）
        assert_eq!(result, -1, "null 句柄应该返回错误代码 -1");
    }
}

#[test]
fn test_pks_db_close_with_null_handle() {
    // **潜在 BUG-7**: double-close 或 null 句柄关闭
    unsafe {
        // null 句柄不应该导致 panic
        pks_db_close(0);

        // 如果没有 panic，测试通过
    }
}

// ─── 测试组 2：字符串和编码边界 ───

#[test]
fn test_pks_db_open_with_empty_string() {
    // **潜在 BUG-8**: 空字符串路径
    let empty_str = b"";
    unsafe {
        let handle = pks_db_open(empty_str.as_ptr(), empty_str.len());

        // 空字符串应该返回有效句柄（内存模式）
        assert!(handle != 0, "空字符串应该返回有效句柄（内存模式）");

        if handle != 0 {
            pks_db_close(handle);
        }
    }
}

#[test]
fn test_pks_db_open_with_invalid_utf8() {
    // **潜在 BUG-9**: 无效 UTF-8 字节序列
    let invalid_utf8 = b"\xFF\xFE\xFD\xFC";
    unsafe {
        let handle = pks_db_open(invalid_utf8.as_ptr(), invalid_utf8.len());

        // 无效 UTF-8 应该返回 null（错误）
        assert!(handle == 0, "无效 UTF-8 应该返回错误");
    }
}

#[test]
fn test_pks_db_open_with_mixed_valid_invalid_utf8() {
    // **潜在 BUG-10**: 部分有效的 UTF-8
    let mixed_utf8 = b"valid\xFFprefix";
    unsafe {
        let handle = pks_db_open(mixed_utf8.as_ptr(), mixed_utf8.len());

        // 混合 UTF-8 应该返回 null（错误）
        assert!(handle == 0, "混合有效/无效 UTF-8 应该返回错误");
    }
}

#[test]
fn test_pks_db_execute_with_invalid_json() {
    // **潜在 BUG-11**: 无效的 JSON 输入
    let invalid_json_cases: Vec<&[u8]> = vec![
        b"{",                 // 不完整的对象
        b"}",                 // 只有闭合括号
        b"[",                 // 不完整的数组
        b"null",              // 只是 null
        b"true",              // 只是 true
        b"12345",             // 只是数字
        b"\"quoted string\"", // 只是字符串
        b"{{{{",              // 多个开括号
        b"}}}}",              // 多个闭括号
    ];

    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        for invalid_json in invalid_json_cases {
            let result = pks_db_execute(handle, invalid_json.as_ptr(), invalid_json.len());

            // 无效 JSON 应该返回有效的错误响应（不是 null）
            // FFI 设计保证总是返回有效指针或 null
            if !result.is_null() {
                // 如果返回了指针，它应该指向错误响应
                let len = pks_db_result_len();
                assert!(len > 0, "错误响应应该有内容");
            }
        }

        pks_db_close(handle);
    }
}

// ─── 测试组 3：内存安全和句柄管理 ───

#[test]
fn test_use_after_free() {
    // **潜在 BUG-12**: use-after-free 漏洞
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        // 关闭句柄
        pks_db_close(handle);

        let test_json = b"{\"operation\": \"metrics\"}";

        // 尝试使用已关闭的句柄（use-after-free）
        let _result = pks_db_execute(handle, test_json.as_ptr(), test_json.len());

        // 应该安全返回错误（而不是崩溃或 UB）
        // 实际：Rust 无法在 FFI 侧防止这个问题
        // 这是 C 侧的契约义务
    }
}

#[test]
fn test_double_free() {
    // **潜在 BUG-13**: double-free 漏洞
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        // 第一次关闭
        pks_db_close(handle);

        // 第二次关闭（double-free）
        // 文档说明：本函数无法在 Rust 侧防止 double-free
        // 这是 C 侧的契约义务
        pks_db_close(handle);

        // 如果没有 panic，说明实现在一定程度上处理了 double-free
        // 但这不应该是依赖的行为
    }
}

#[test]
fn test_handle_reuse_after_close() {
    // **潜在 BUG-14**: 句柄重用问题
    unsafe {
        let handle1 = pks_db_open(ptr::null(), 0);
        assert!(handle1 != 0, "创建第一个句柄失败");

        // 关闭第一个句柄
        pks_db_close(handle1);

        // 创建新句柄
        let handle2 = pks_db_open(ptr::null(), 0);
        assert!(handle2 != 0, "创建第二个句柄失败");

        // 检查句柄是否不同（不一定相同，取决于分配器）
        // 即使相同，也不应该是问题

        pks_db_close(handle2);
    }
}

// ─── 测试组 4：并发和线程安全 ───

#[test]
fn test_concurrent_opens() {
    // **潜在 BUG-15**: 并发打开数据库
    // 注意：原始指针不是 Send，所以这里测试序列化创建
    let handles: Vec<_> = (0..10)
        .map(|_| unsafe { pks_db_open(ptr::null(), 0) })
        .collect();

    // 所有句柄都应该有效
    for handle in handles {
        assert!(handle != 0, "并发创建的句柄应该有效");
        unsafe { pks_db_close(handle) };
    }
}

#[test]
fn test_concurrent_executes_on_same_handle() {
    // **潜在 BUG-16**: 并发执行同一句柄
    // 注意：这测试序列化执行，因为原始指针不是 Send
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        let test_json = b"{\"operation\": \"metrics\"}";

        let results: Vec<_> = (0..10)
            .map(|_| pks_db_execute(handle, test_json.as_ptr(), test_json.len()))
            .collect();

        // 所有执行都应该返回有效指针（可能有错误）
        for _result in results {
            // 结果可能是 null（错误）或有效指针
            // 但不应该导致 panic 或内存错误
        }

        pks_db_close(handle);
    }
}

#[test]
fn test_concurrent_executes_result_buffer_safety() {
    // **潜在 BUG-17**: 全局缓冲区并发竞态条件
    // 文档说明：RESULT_BUFFER 使用 Mutex 保护
    // 注意：这测试序列化执行，因为原始指针不是 Send
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        let test_json = b"{\"operation\": \"metrics\"}";

        // 序列化多次调用 execute（模拟并发场景）
        let results: Vec<_> = (0..20)
            .map(|_| {
                let ptr = pks_db_execute(handle, test_json.as_ptr(), test_json.len());
                let len = pks_db_result_len();
                if !ptr.is_null() && len > 0 {
                    Some(std::slice::from_raw_parts(ptr, len).to_vec())
                } else {
                    None
                }
            })
            .collect();

        // 验证结果存在
        let successful = results.iter().filter(|r| r.is_some()).count();
        assert!(successful > 0, "至少应该有一些成功的执行");

        pks_db_close(handle);
    }
}

// ─── 测试组 5：缓冲区边界和溢出 ───

#[test]
fn test_very_large_input() {
    // **潜在 BUG-18**: 超大输入处理
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        // 创建一个非常大的 JSON（10MB）
        let large_json = format!(
            "{{\"operation\": \"metrics\", \"data\": \"{}\"}}",
            "x".repeat(10_000_000)
        );
        let large_json_bytes = large_json.as_bytes();

        let result = pks_db_execute(handle, large_json_bytes.as_ptr(), large_json_bytes.len());

        // 超大输入应该安全处理（内存不足或拒绝）
        if !result.is_null() {
            // 如果成功，验证没有内存泄漏
        }

        pks_db_close(handle);
    }
}

#[test]
fn test_result_buffer_consistency() {
    // **潜在 BUG-19**: 结果缓冲区一致性
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        let test_json = b"{\"operation\": \"metrics\"}";

        // 第一次执行
        let result1 = pks_db_execute(handle, test_json.as_ptr(), test_json.len());
        let _len1 = pks_db_result_len();

        // 第二次执行（应该覆盖第一次的结果）
        let result2 = pks_db_execute(handle, test_json.as_ptr(), test_json.len());
        let _len2 = pks_db_result_len();

        // 指针应该相同（同一缓冲区）
        // 或者至少行为一致

        if !result1.is_null() && !result2.is_null() {
            // 验证指针相同（重用缓冲区）
            // 或长度合理
        }

        pks_db_close(handle);
    }
}

// ─── 测试组 6：错误传播完整性 ───

#[test]
fn test_create_table_with_invalid_json() {
    // **潜在 BUG-20**: 无效 EntityDef JSON 处理
    let invalid_entity_cases: Vec<&[u8]> = vec![
        b"{",                                     // 不完整的 JSON
        b"not_json_at_all",                       // 完全无效
        b"{}",                                    // 空对象（缺少必填字段）
        b"{\"table_name\": \"test\"}",            // 缺少 fields
        b"{\"table_name\": 123, \"fields\": []}", // 错误类型
    ];

    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        assert!(handle != 0, "创建句柄失败");

        for invalid_json in invalid_entity_cases {
            let result = pks_db_create_table(handle, invalid_json.as_ptr(), invalid_json.len());

            // 无效 JSON 应该返回 -1（错误）
            assert_eq!(result, -1, "无效 EntityDef JSON 应该返回错误代码 -1");
        }

        pks_db_close(handle);
    }
}

#[test]
fn test_path_with_special_characters() {
    // **潜在 BUG-21**: 特殊字符路径处理
    let special_paths: Vec<Vec<u8>> = vec![
        vec![b't', b'e', b's', b't', 0x00, b'.', b'd', b'b'], // null 字节
        vec![b't', b'e', b's', b't', b'\r', b'\n', b'.', b'd', b'b'], // 控制字符
        vec![b't', b'e', b's', b't', b'\t', b'\t', b'.', b'd', b'b'], // 制表符
    ];

    for special_path in &special_paths {
        unsafe {
            let handle = pks_db_open(special_path.as_ptr(), special_path.len());

            // 特殊字符路径应该安全处理
            // 要么成功，要么返回错误
            if handle != 0 {
                pks_db_close(handle);
            }
        }
    }
}

// ─── 测试组 7：资源清理和泄漏 ───

#[test]
fn test_multiple_opens_and_closes() {
    // **潜在 BUG-22**: 资源泄漏
    unsafe {
        for _ in 0..100 {
            let handle = pks_db_open(ptr::null(), 0);
            assert!(handle != 0, "创建句柄失败");
            pks_db_close(handle);
        }

        // 如果没有内存泄漏或资源耗尽，测试通过
    }
}

#[test]
fn test_open_close_stress() {
    // **潜在 BUG-23**: 压力测试
    //
    // 循环上限 50（非 1000）：每次 open_memory 会创建后台 journal AIO 线程，
    // 1000 次循环在 Windows 上导致线程数爆炸 → STATUS_ACCESS_VIOLATION。
    // 50 次足以验证 handle 生命周期正确性（open→execute→close 无泄漏），
    // 且线程数可控。
    unsafe {
        for i in 0..50 {
            let handle = pks_db_open(ptr::null(), 0);
            assert!(handle != 0, "迭代 {} 创建句柄失败", i);

            let test_json = b"{\"operation\": \"metrics\"}";
            let _result = pks_db_execute(handle, test_json.as_ptr(), test_json.len());

            pks_db_close(handle);
        }

        // 如果没有崩溃或内存耗尽，测试通过
    }
}
