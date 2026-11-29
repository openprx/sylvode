use super::refused;
use crate::error::ApiError;
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

pub struct Delta {
    pub add: BTreeSet<Uuid>,
    pub remove: BTreeSet<Uuid>,
    pub check: BTreeSet<Uuid>,
}

fn id(input: &Value) -> Result<Uuid, ApiError> {
    input
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| refused("relation_not_readable"))
}
fn ids(input: &Value) -> Result<BTreeSet<Uuid>, ApiError> {
    let items = input
        .as_array()
        .filter(|v| v.len() <= 200)
        .ok_or_else(|| refused("relation_cardinality"))?;
    let ids = items.iter().map(id).collect::<Result<BTreeSet<_>, _>>()?;
    if ids.len() != items.len() {
        return Err(refused("relation_cardinality"));
    }
    Ok(ids)
}
impl Delta {
    pub(super) fn parse(input: &Value, many: bool, creating: bool, current: &BTreeSet<Uuid>) -> Result<Self, ApiError> {
        let (add, remove) = if !many {
            let add = if input.is_null() {
                BTreeSet::new()
            } else {
                BTreeSet::from([id(input)?])
            };
            let remove = current.difference(&add).copied().collect();
            (add, remove)
        } else if creating {
            (ids(input)?, BTreeSet::new())
        } else {
            let ops = input
                .as_object()
                .filter(|o| !o.is_empty() && o.keys().all(|k| matches!(k.as_str(), "add" | "remove")))
                .ok_or_else(|| refused("relation_cardinality"))?;
            (
                ops.get("add").map(ids).transpose()?.unwrap_or_default(),
                ops.get("remove").map(ids).transpose()?.unwrap_or_default(),
            )
        };
        if !add.is_disjoint(&remove) {
            return Err(refused("relation_cardinality"));
        }
        Ok(Self {
            check: add.union(&remove).copied().collect(),
            add: add.difference(current).copied().collect(),
            remove: remove.intersection(current).copied().collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn changing_visible_members_preserves_unmentioned_hidden_member() -> Result<(), ApiError> {
        let (visible, hidden, new) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let current = BTreeSet::from([visible, hidden]);
        let delta = Delta::parse(&json!({"add":[new],"remove":[visible]}), true, false, &current)?;
        assert_eq!(delta.remove, BTreeSet::from([visible]));
        assert_eq!(delta.add, BTreeSet::from([new]));
        assert!(Delta::parse(&json!([new]), true, false, &current).is_err());
        Ok(())
    }
}
