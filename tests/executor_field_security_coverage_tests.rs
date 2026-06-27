//! src/executor/field_security.rs coverage supplement.
//!
//! The existing executor_field_security_tests.rs covers only `mask_value` (6
//! tests). This file targets the UNCOVERED `FieldSecurity` struct:
//! - from_table: schema hidden/sensitive + req_sensitive merge + table-missing
//! - is_hidden / is_sensitive / is_empty
//! - apply: hidden → None, sensitive → Some(masked), normal → Some(clone)
//! Plus mask_value edge cases not in the existing file (email no-domain,
//! single-char local, ID-with-X, empty string, non-string types).

use dashmap::DashMap;
use pks_db::entity::{EntityDef, FieldDef};
use pks_db::executor::field_security::{FieldSecurity, mask_value};
use serde_json::{Value, json};
use std::sync::Arc;

// ============================================================================
// Fixture builders
// ============================================================================

/// Build an entity_graph containing one table with the given field definitions.
fn graph_with(table: &str, fields: Vec<FieldDef>) -> Arc<DashMap<String, EntityDef>> {
    let graph: DashMap<String, EntityDef> = DashMap::new();
    graph.insert(
        table.to_string(),
        EntityDef {
            table_name: table.to_string(),
            fields,
            ..Default::default()
        },
    );
    Arc::new(graph)
}

fn field(name: &str, hidden: bool, sensitive: bool) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        hidden,
        sensitive,
        ..Default::default()
    }
}

// ============================================================================
// FieldSecurity::from_table — schema hidden / sensitive extraction
// ============================================================================

/// Schema hidden fields populate the hidden set.
#[test]
fn from_table_schema_hidden_fields_added_to_hidden_set() {
    // Arrange
    let graph = graph_with(
        "users",
        vec![
            field("id", false, false),
            field("password", true, false),
            field("token", true, false),
        ],
    );

    // Act
    let fs = FieldSecurity::from_table("users", &[], &graph);

    // Assert
    assert!(fs.is_hidden("password"), "password should be hidden");
    assert!(fs.is_hidden("token"), "token should be hidden");
    assert!(!fs.is_hidden("id"), "id should NOT be hidden");
}

/// Schema sensitive fields populate the sensitive set (not hidden).
#[test]
fn from_table_schema_sensitive_fields_added_to_sensitive_set() {
    // Arrange
    let graph = graph_with(
        "users",
        vec![
            field("phone", false, true),
            field("email", false, true),
            field("name", false, false),
        ],
    );

    // Act
    let fs = FieldSecurity::from_table("users", &[], &graph);

    // Assert — sensitive fields are masked, not hidden
    assert!(fs.is_sensitive("phone"));
    assert!(fs.is_sensitive("email"));
    assert!(!fs.is_sensitive("name"));
    assert!(
        !fs.is_hidden("phone"),
        "sensitive field should not be hidden"
    );
}

/// A field can be both hidden and sensitive (both flags set).
#[test]
fn from_table_field_both_hidden_and_sensitive() {
    // Arrange
    let graph = graph_with("t", vec![field("secret", true, true)]);

    // Act
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Assert — hidden takes precedence in apply(), but both sets record it
    assert!(fs.is_hidden("secret"));
    assert!(fs.is_sensitive("secret"));
}

// ============================================================================
// FieldSecurity::from_table — req_sensitive merge
// ============================================================================

/// Request-layer sensitive list is merged into the hidden set (extra hiding).
#[test]
fn from_table_req_sensitive_merged_into_hidden() {
    // Arrange — schema has no hidden fields; req asks to hide "salary"
    let graph = graph_with("employees", vec![field("salary", false, false)]);
    let req_sensitive = vec!["salary".to_string(), "ssn".to_string()];

    // Act
    let fs = FieldSecurity::from_table("employees", &req_sensitive, &graph);

    // Assert — req_sensitive fields are hidden (not just sensitive)
    assert!(
        fs.is_hidden("salary"),
        "req-sensitive field should be hidden"
    );
    assert!(fs.is_hidden("ssn"));
    assert!(
        !fs.is_sensitive("salary"),
        "req-sensitive goes to hidden, not sensitive"
    );
}

/// Schema hidden + req_sensitive combine without overlap loss.
#[test]
fn from_table_schema_hidden_plus_req_sensitive_union() {
    // Arrange
    let graph = graph_with("t", vec![field("password", true, false)]);
    let req = vec!["api_key".to_string()];

    // Act
    let fs = FieldSecurity::from_table("t", &req, &graph);

    // Assert — both schema-hidden and req-sensitive are hidden
    assert!(fs.is_hidden("password"));
    assert!(fs.is_hidden("api_key"));
}

// ============================================================================
// FieldSecurity::from_table — table not in graph
// ============================================================================

/// Table absent from entity_graph yields an empty policy (no panic).
#[test]
fn from_table_missing_in_graph_yields_empty_policy() {
    // Arrange — graph has "users" but we ask for "ghost"
    let graph = graph_with("users", vec![field("password", true, false)]);

    // Act
    let fs = FieldSecurity::from_table("ghost", &[], &graph);

    // Assert
    assert!(fs.is_empty(), "missing table should produce empty policy");
    assert!(!fs.is_hidden("password"));
    assert!(!fs.is_sensitive("password"));
}

/// Empty entity_graph (no tables) yields empty policy for any table.
#[test]
fn from_table_empty_graph_yields_empty_policy() {
    // Arrange
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());

    // Act
    let fs = FieldSecurity::from_table("any", &["x".to_string()], &graph);

    // Assert — req_sensitive still applies even without schema
    assert!(fs.is_hidden("x"), "req_sensitive applies without schema");
    assert!(!fs.is_empty(), "req_sensitive makes policy non-empty");
}

// ============================================================================
// is_empty
// ============================================================================

/// Policy with no hidden/sensitive fields and no req_sensitive is empty.
#[test]
fn is_empty_when_no_hidden_or_sensitive() {
    // Arrange
    let graph = graph_with("t", vec![field("a", false, false)]);

    // Act
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Assert
    assert!(fs.is_empty());
}

/// Policy with schema flags is non-empty.
#[test]
fn is_empty_false_when_schema_has_hidden() {
    // Arrange
    let graph = graph_with("t", vec![field("a", true, false)]);

    // Act
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Assert
    assert!(!fs.is_empty());
}

// ============================================================================
// apply — the core dispatch (hidden → None, sensitive → masked, normal → clone)
// ============================================================================

/// apply on a hidden field returns None (caller should filter it out).
#[test]
fn apply_hidden_field_returns_none() {
    // Arrange
    let graph = graph_with("t", vec![field("password", true, false)]);
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Act
    let result = fs.apply("password", &Value::from("secret123"));

    // Assert
    assert!(result.is_none(), "hidden field must be filtered out");
}

/// apply on a sensitive field returns Some(masked_value).
#[test]
fn apply_sensitive_field_returns_masked() {
    // Arrange
    let graph = graph_with("t", vec![field("phone", false, true)]);
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Act
    let result = fs.apply("phone", &Value::from("13812345678"));

    // Assert — masked per phone rule
    assert_eq!(result, Some(Value::from("138****5678")));
}

/// apply on a normal field returns Some(clone of original).
#[test]
fn apply_normal_field_returns_clone() {
    // Arrange
    let graph = graph_with("t", vec![field("name", false, false)]);
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Act
    let result = fs.apply("name", &Value::from("Alice"));

    // Assert — unchanged
    assert_eq!(result, Some(Value::from("Alice")));
}

/// apply on a field not in any set returns the original (passthrough).
#[test]
fn apply_unknown_field_passthrough() {
    // Arrange — policy exists but field is neither hidden nor sensitive
    let graph = graph_with("t", vec![field("secret", true, false)]);
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Act
    let result = fs.apply("public_field", &Value::from(42));

    // Assert
    assert_eq!(result, Some(Value::from(42)));
}

/// Hidden takes precedence over sensitive when both flags set.
#[test]
fn apply_hidden_overrides_sensitive() {
    // Arrange
    let graph = graph_with("t", vec![field("s", true, true)]);
    let fs = FieldSecurity::from_table("t", &[], &graph);

    // Act
    let result = fs.apply("s", &Value::from("13812345678"));

    // Assert — hidden wins → None (not masked)
    assert!(result.is_none(), "hidden must override sensitive");
}

// ============================================================================
// mask_value edge cases not covered by executor_field_security_tests.rs
// ============================================================================

/// Email with no valid domain (just "@") falls through to general mask.
#[test]
fn mask_value_email_no_valid_domain_uses_general_mask() {
    // Arrange — "ab@" → domain is "@" (len 1, ≤ 1) → general mask of local "ab"
    // local has 2 chars → "****"
    let result = mask_value(&Value::from("ab@"));
    // Assert — local.len() == 2 → full asterisks
    assert_eq!(result, Value::from("****"));
}

/// Email with single-char local part → "*<domain>".
#[test]
fn mask_value_email_single_char_local() {
    // Arrange — "a@b.com": local "a" has 1 char → "*@b.com"
    let result = mask_value(&Value::from("a@b.com"));

    // Assert
    assert_eq!(result, Value::from("*@b.com"));
}

/// ID card with X suffix (18 chars, last is X) is masked as ID.
#[test]
fn mask_value_id_card_with_x_suffix() {
    // Arrange — 18 chars, first 17 digits, last 'X'
    let result = mask_value(&Value::from("11010119900101123X"));

    // Assert — prefix 6 + **** + suffix 4
    assert_eq!(result, Value::from("110101****123X"));
}

/// Empty string → "****" (≤ 2 chars rule).
#[test]
fn mask_value_empty_string() {
    assert_eq!(mask_value(&Value::from("")), Value::from("****"));
}

/// Exactly 2-char string → "****".
#[test]
fn mask_value_two_char_string() {
    assert_eq!(mask_value(&Value::from("hi")), Value::from("****"));
}

/// Non-string JSON types pass through unchanged.
#[test]
fn mask_value_non_string_types_passthrough() {
    // Boolean
    assert_eq!(mask_value(&Value::from(true)), Value::from(true));
    // Null
    assert_eq!(mask_value(&Value::Null), Value::Null);
    // Number (float)
    assert_eq!(mask_value(&json!(3.14)), json!(3.14));
    // Array (complex type)
    assert_eq!(mask_value(&json!([1, 2, 3])), json!([1, 2, 3]));
    // Object
    assert_eq!(mask_value(&json!({"k": "v"})), json!({"k": "v"}));
}

/// Long unicode string: keeps first and last char, masks middle.
#[test]
fn mask_value_unicode_string_preserves_boundaries() {
    // Arrange — 3 CJK chars (> 2), general rule: first + **** + last
    let result = mask_value(&Value::from("张三丰"));

    // Assert — first '张', last '丰'
    assert_eq!(result, Value::from("张****丰"));
}

/// 11-char non-numeric string is NOT treated as phone (general mask).
#[test]
fn mask_value_eleven_chars_non_digit_not_phone() {
    // Arrange — 11 chars but contains letters → not a phone
    let result = mask_value(&Value::from("abcdefghijk"));

    // Assert — general rule: first + **** + last
    assert_eq!(result, Value::from("a****k"));
}
