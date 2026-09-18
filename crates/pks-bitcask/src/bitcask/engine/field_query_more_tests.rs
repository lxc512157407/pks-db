//! bitcask::engine::field_query 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 21.05%——for_each_value_in_regions
//! （ZoneMap 纯扫描 fallback，#[allow(dead_code)] 保留路径）零覆盖。

use crate::bitcask::engine::PksEngine;
use std::collections::HashSet;

/// for_each_value_in_regions：全候选时逐行回调 value；空候选零回调；
/// 读窗口 read_size(≈4361B) 超过 EOF 的行被静默跳过（best-effort fallback 语义，
/// 文件必须足够大使早期行可读——小文件全跳过是产品现状，钉死防误判为"回调坏了"）
#[test]
fn for_each_value_in_regions_delivers_rows() {
    let dir = tempfile::tempdir().unwrap();
    let e = PksEngine::open(&dir.path().join("fqv")).unwrap();
    e.create_namespace("fvns").unwrap();

    // 300 行 ≈ 10KB+ 文件，早期行（offset + 4361 ≤ 文件长）必然可读
    let first_row = b"{\"score\": 0}".to_vec();
    for i in 0..300i64 {
        let row = format!("{{\"score\": {}}}", i * 7);
        e.insert("fvns", &i.to_le_bytes(), row.as_bytes()).unwrap();
    }
    e.flush().unwrap();

    // 全 region 候选：至少回调整批早期行
    let all: HashSet<u16> = e.regions.metas().iter().map(|m| m.id).collect();
    let mut got: Vec<Vec<u8>> = Vec::new();
    e.for_each_value_in_regions("fvns", &all, |v| got.push(v.to_vec()))
        .expect("扫描成功");

    assert!(
        got.iter().any(|g| g == &first_row),
        "回调必须含首行（实得 {} 行）",
        got.len()
    );
    assert!(
        got.len() >= 100,
        "10KB 文件应有大量行可读（实得 {} 行）",
        got.len()
    );

    // 空候选：零回调（filter 短路）
    let mut none = 0usize;
    e.for_each_value_in_regions("fvns", &HashSet::new(), |_| none += 1)
        .expect("空候选扫描成功");
    assert_eq!(none, 0, "空候选不得回调");
}

/// 不存在的 namespace：返回 Err（不 panic）
#[test]
fn for_each_value_in_regions_unknown_ns_is_err() {
    let dir = tempfile::tempdir().unwrap();
    let e = PksEngine::open(&dir.path().join("fqv2")).unwrap();
    let all: HashSet<u16> = e.regions.metas().iter().map(|m| m.id).collect();
    let r = e.for_each_value_in_regions("no_such_ns", &all, |_| {});
    assert!(r.is_err(), "未知 namespace 应 Err");
}
