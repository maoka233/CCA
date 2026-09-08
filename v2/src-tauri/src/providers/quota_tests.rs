use super::*;

#[test]
fn grouped_quota_ignores_disabled_and_preserves_real_zero() {
    let data = json!({"groups":[{"displayName":"Claude","buckets":[{"displayName":"5h","remainingFraction":0,"resetTime":"2026-09-07T00:00:00Z"},{"displayName":"disabled","remainingFraction":1,"disabled":true},{"displayName":"unknown"}]}]});
    let tiers = summary_tiers(&data);
    assert_eq!(tiers.len(), 1);
    assert_eq!(tiers[0].remaining, 0.0);
    assert_eq!(tiers[0].utilization, 100.0);
    assert_eq!(tiers[0].name, "Claude · 5h");
}
#[test]
fn ungrouped_quota_ignores_disabled_buckets_too() {
    let tiers = summary_tiers(
        &json!({"buckets":[{"displayName":"active","remainingFraction":"0.8"},{"displayName":"disabled","remainingFraction":1,"disabled":true}]}),
    );
    assert_eq!(tiers.len(), 1);
    assert_eq!(tiers[0].remaining, 80.0);
}
#[test]
fn model_fallback_accepts_object_and_takes_worst_duplicate() {
    let tiers = model_tiers(
        &json!({"models":{"a":{"displayName":"Model A","quotaInfo":{"remainingFraction":0.5}},"b":{"displayName":"Model A","quotaInfo":{"remainingFraction":0.2}},"internal":{"quotaInfo":{"remainingFraction":1}},"unknown":{"displayName":"No quota"}}}),
    );
    assert_eq!(tiers.len(), 1);
    assert_eq!(tiers[0].remaining, 20.0);
}
#[test]
fn model_fallback_accepts_array_and_missing_data_is_not_full_quota() {
    let tiers = model_tiers(
        &json!({"models":[{"displayName":"Model B","quota_info":{"remaining_fraction":"0.75"}},{"displayName":"Missing","quotaInfo":{}}]}),
    );
    assert_eq!(tiers.len(), 1);
    assert_eq!(tiers[0].remaining, 75.0);
    assert!(model_tiers(&json!({"models":[]})).is_empty());
    assert!(remaining_fraction(&json!({"remainingFraction":"NaN"})).is_none());
}
