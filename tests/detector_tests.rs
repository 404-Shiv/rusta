use rusta::detector::{classify_value, is_missing, ColumnType, TypeCounts, ValueKind};

#[test]
fn test_missing_value_policy() {
    assert!(is_missing(""));
    assert!(is_missing("   \t\r\n  "));
    assert!(!is_missing("NA"));
    assert!(!is_missing("null"));
    assert!(!is_missing("0"));
}

#[test]
fn test_classify_value_all_kinds() {
    assert_eq!(classify_value("42"), ValueKind::Integer);
    assert_eq!(classify_value(" -17 "), ValueKind::Integer);
    assert_eq!(classify_value("3.14"), ValueKind::Float);
    assert_eq!(classify_value("NaN"), ValueKind::Text);
    assert_eq!(classify_value("inf"), ValueKind::Text);
    assert_eq!(classify_value("true"), ValueKind::Boolean);
    assert_eq!(classify_value("YES"), ValueKind::Boolean);
    assert_eq!(classify_value("no"), ValueKind::Boolean);
    assert_eq!(classify_value("2026-12-25"), ValueKind::Date);
    assert_eq!(classify_value("2026-02-29"), ValueKind::Text);
    assert_eq!(classify_value("2024-02-29"), ValueKind::Date);
    assert_eq!(classify_value("25/12/2026"), ValueKind::Date);
    assert_eq!(classify_value("hello"), ValueKind::Text);
}

#[test]
fn test_type_counts_infer_pure_and_empty() {
    let empty = TypeCounts::default().infer();
    assert_eq!(empty.detected_type, ColumnType::Empty);
    assert_eq!(empty.consistent_count, 0);
    assert_eq!(empty.inconsistent_count, 0);
    assert!(!empty.has_mixed_types);

    let mut numeric = TypeCounts::default();
    numeric.record(ValueKind::Integer);
    numeric.record(ValueKind::Integer);
    numeric.record(ValueKind::Float);
    let inferred = numeric.infer();
    assert_eq!(inferred.detected_type, ColumnType::Float);
    assert_eq!(inferred.inconsistent_count, 0);
    assert!(!inferred.has_mixed_types);
}

#[test]
fn test_type_counts_threshold_and_mixed_fallback() {
    let mut mostly_ints = TypeCounts::default();
    for _ in 0..4 {
        mostly_ints.record(ValueKind::Integer);
    }
    mostly_ints.record(ValueKind::Text);
    let inf = mostly_ints.infer();
    assert_eq!(inf.detected_type, ColumnType::Integer);
    assert_eq!(inf.consistent_count, 4);
    assert_eq!(inf.inconsistent_count, 1);
    assert!(inf.has_mixed_types);

    let mut mixed = TypeCounts::default();
    mixed.record(ValueKind::Integer);
    mixed.record(ValueKind::Text);
    let inf_mixed = mixed.infer();
    assert_eq!(inf_mixed.detected_type, ColumnType::Text);
    assert!(inf_mixed.has_mixed_types);
    assert_eq!(inf_mixed.inconsistent_count, 1);
}

#[test]
fn test_column_type_display_labels() {
    assert_eq!(ColumnType::Integer.to_string(), "Integer");
    assert_eq!(ColumnType::Float.to_string(), "Float");
    assert_eq!(ColumnType::Boolean.to_string(), "Boolean");
    assert_eq!(ColumnType::Date.to_string(), "Date");
    assert_eq!(ColumnType::Text.to_string(), "Text");
    assert_eq!(ColumnType::Empty.to_string(), "Empty / Unknown");
}
