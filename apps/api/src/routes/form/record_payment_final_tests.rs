#![cfg(test)]
//! Final review: no accepted payment configuration can leave its expiry write refusable.
use super::*;

#[test]
fn b4_final_expiry_destination_cannot_be_refused_by_state_rules_or_uniqueness() {
    let validate = |schema: &Value| crate::forms::schema::ensure_valid_schema(schema, None);
    validate(&order_schema()).expect("the base payment machine stays valid");
    // The reviewer's case: a state validation rule that admits the outcomes but not `expired`.
    let mut enum_rule = order_schema();
    enum_rule["fields"][1]["rules"] =
        json!({"validate":[{"rule":"enum","values":["pending","paid","cancelled","refunded"]}]});
    // A CEL rule cannot be decided at save, even one that admits every option.
    let mut any_rule = order_schema();
    any_rule["fields"][1]["rules"] = json!({"validate":[{"cel":"value != ''"}]});
    let mut unique_state = order_schema();
    unique_state["unique"] = json!([{"fields":["customer","status"],"on_conflict":"refuse"}]);
    for (case, schema) in [("enum", &enum_rule), ("cel", &any_rule), ("unique", &unique_state)] {
        // Each schema is valid without the payment, so the refusal below is the expiry guarantee.
        let mut unpaid = schema.clone();
        unpaid["fields"]
            .as_array_mut()
            .unwrap()
            .retain(|f| f["type"] != "payment");
        validate(&unpaid).unwrap_or_else(|e| panic!("{case} without payment: {e:?}"));
        assert!(
            matches!(
                validate(schema),
                Err(ApiError::Coded {
                    code: "schema_invalid",
                    ..
                })
            ),
            "{case}: {:?}",
            validate(schema)
        );
    }
    let mut empty_rules = order_schema();
    empty_rules["fields"][1]["rules"] = json!({"validate":[]});
    validate(&empty_rules).expect("an empty rule list refuses nothing");
    // A built-in rule that admits the expiry option is provably harmless to the timer.
    let mut admits_expiry = order_schema();
    admits_expiry["fields"][1]["rules"] =
        json!({"validate":[{"rule":"enum","values":["pending","cancelled","expired","refunded"]}]});
    validate(&admits_expiry).expect("the expiry option passes every built-in rule");
}
