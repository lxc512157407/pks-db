use super::*;



fn report(status: VerificationStatus, src: u64, tgt: u64) -> VerificationReport {

    VerificationReport {

        source_table: "s".into(),

        target_table: "t".into(),

        source_row_count: src,

        target_row_count: tgt,

        field_count: 4,

        target_field_count: 4,

        pk_duplicate_count: 0,

        pk_duplicate_samples: vec![],

        null_loss_count: 0,

        null_loss_samples: vec![],

        errors: vec![],

        precision_warnings: vec![],

        sample_results: vec![],

        verified_at: chrono::Utc::now().to_rfc3339(),

        status,

    }

}



#[test]

fn is_passed_only_for_passed_status() {

    assert!(report(VerificationStatus::Passed, 10, 10).is_passed());

    assert!(!report(VerificationStatus::RowCountMismatch, 10, 9).is_passed());

    assert!(!report(VerificationStatus::Failed, 0, 0).is_passed());

}



#[test]

fn row_count_diff_directions() {

    assert_eq!(report(VerificationStatus::Passed, 100, 90).row_count_diff(), 10, "源多");

    assert_eq!(report(VerificationStatus::Passed, 90, 100).row_count_diff(), -10, "目标多");

    assert_eq!(report(VerificationStatus::Passed, 50, 50).row_count_diff(), 0, "相等");

}



#[test]

fn compare_values_one_side_null() {

    // 单侧 null → Mismatch（807-810 行路径）

    let (s1, note1) = compare_values(&serde_json::Value::Null, &serde_json::json!(5));

    assert_eq!(s1, SampleStatus::Mismatch);

    assert!(note1.contains("null difference"), "{note1}");

    let (s2, _) = compare_values(&serde_json::json!(5), &serde_json::Value::Null);

    assert_eq!(s2, SampleStatus::Mismatch);

}



#[test]

fn compare_values_type_mismatch() {

    // 字符串 vs 数字 → Mismatch

    let (s, _) = compare_values(&serde_json::json!("5"), &serde_json::json!(5));

    assert_eq!(s, SampleStatus::Mismatch);

    // bool vs 数字 → Mismatch

    let (s2, _) = compare_values(&serde_json::json!(true), &serde_json::json!(1));

    assert_eq!(s2, SampleStatus::Mismatch);

}



#[test]

fn compare_values_bool_equal() {

    let (s, _) = compare_values(&serde_json::json!(true), &serde_json::json!(true));

    assert_eq!(s, SampleStatus::Consistent);

    let (s2, _) = compare_values(&serde_json::json!(false), &serde_json::json!(true));

    assert_eq!(s2, SampleStatus::Mismatch);

}

