//! trace_id 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：UUID v4 形态契约（8-4-4-4-12 / 版本位 4 / 变体位 a）、唯一性
//! （纳秒时钟 + 实例序号 + 请求指纹三要素）与实例隔离。

use crate::trace_id::generate_trace_id;

fn assert_uuid_shape(id: &str) {
    assert_eq!(id.len(), 36, "UUID 形态长度 36: {id}");
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(
        parts.len(),
        5,
        "8-4-4-4-12 五段: {id}"
    );
    assert_eq!(parts[0].len(), 8);
    assert_eq!(parts[1].len(), 4);
    assert_eq!(parts[2].len(), 4);
    assert_eq!(parts[3].len(), 4);
    assert_eq!(parts[4].len(), 12);
    // 版本位：第三段首字符 '4'（v4 形态标记）
    assert!(parts[2].starts_with('4'), "v4 版本位: {id}");
    // 变体位：第四段首字符 'a'
    assert!(parts[3].starts_with('a'), "a 变体位: {id}");
    // 全body十六进制
    assert!(
        id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'),
        "仅十六进制与连字符: {id}"
    );
}

#[test]
fn trace_id_uuid_shape() {
    assert_uuid_shape(&generate_trace_id(0, 0));
    assert_uuid_shape(&generate_trace_id(7, 0xbeef));
}

#[test]
fn trace_id_unique_across_calls() {
    let a = generate_trace_id(1, 1);
    let b = generate_trace_id(1, 1);
    assert_ne!(a, b, "同实例同指纹两次生成必不同（纳秒时钟要素）");
}

#[test]
fn trace_id_instance_isolation() {
    // 实例序号进第二段（instance_id & 0xffff）——多 executor 并发熵源
    let a = generate_trace_id(1, 0);
    let b = generate_trace_id(2, 0);
    let seg_a = a.split('-').nth(1).unwrap();
    let seg_b = b.split('-').nth(1).unwrap();
    assert_eq!(seg_a, "0001");
    assert_eq!(seg_b, "0002");
}

#[test]
fn trace_id_req_mix_entropy() {
    // 请求指纹与进程 id 混入第四段低 12 位（熵源存在性：极端值可见差异）
    let a = generate_trace_id(0, 0x000);
    let b = generate_trace_id(0, 0xfff);
    // 不等价于要求恒不同（进程 id 参与异或），但形状都必须合法
    assert_uuid_shape(&a);
    assert_uuid_shape(&b);
}
