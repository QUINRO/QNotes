//! Undo history that stores only what an edit changed.
//!
//! Keeping a full copy of the page for each of the 50 undo steps repeats every stroke
//! 50 times. A delta keeps the order of the items plus the items that differ, so a step
//! costs about as much as the edit itself.

use serde_json::Value;
use std::collections::HashMap;

/// How to turn one list of page items into another.
pub enum ItemsDelta {
    /// Items without usable unique ids are kept whole.
    Full(Vec<Value>),
    Changed {
        /// Item ids of the target list, in order.
        order: Vec<String>,
        /// Target items that differ from the base list, or are not in it.
        values: HashMap<String, Value>,
    },
}

/// Unique string ids of the items, or None when some item has none or two share one.
fn ids(items: &[Value]) -> Option<Vec<&str>> {
    let ids: Vec<&str> = items
        .iter()
        .map(|item| item["id"].as_str())
        .collect::<Option<_>>()?;
    let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
    (unique.len() == ids.len()).then_some(ids)
}

impl ItemsDelta {
    /// The delta that rebuilds `target` from `base`.
    pub fn between(base: &[Value], target: &[Value]) -> Self {
        let (Some(base_ids), Some(target_ids)) = (ids(base), ids(target)) else {
            return Self::Full(target.to_vec());
        };
        let known: HashMap<&str, &Value> = base_ids.iter().copied().zip(base).collect();
        let values = target_ids.iter().copied().zip(target)
            .filter(|(id, item)| known.get(*id) != Some(item))
            .map(|(id, item)| (id.to_owned(), item.clone()))
            .collect();
        Self::Changed {
            order: target_ids.into_iter().map(str::to_owned).collect(),
            values,
        }
    }

    /// Rebuilds the target list from `base`, which is consumed. None when an item of the
    /// target is in neither the base nor the stored changes: the page is then left alone
    /// instead of silently losing that item.
    pub fn apply(&self, base: Vec<Value>) -> Option<Vec<Value>> {
        match self {
            Self::Full(items) => Some(items.clone()),
            Self::Changed { order, values } => {
                let mut kept: HashMap<String, Value> = base
                    .into_iter()
                    .filter_map(|item| Some((item["id"].as_str()?.to_owned(), item)))
                    .collect();
                order
                    .iter()
                    .map(|id| values.get(id).cloned().or_else(|| kept.remove(id)))
                    .collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn items(ids: &[&str]) -> Vec<Value> {
        ids.iter()
            .map(|id| json!({"id":id,"type":"stroke","pts":[[1,2,3],[4,5,6]]}))
            .collect()
    }

    #[test]
    fn a_delta_restores_added_removed_changed_and_reordered_items() {
        let before = items(&["a", "b", "c"]);
        let mut after = items(&["c", "a", "d"]);
        after[1]["color"] = json!("#f00");
        let undo = ItemsDelta::between(&after, &before);
        let redo = ItemsDelta::between(&before, &after);
        assert_eq!(undo.apply(after.clone()), Some(before.clone()));
        assert_eq!(redo.apply(before), Some(after));
    }

    #[test]
    fn only_changed_items_are_stored() {
        let before = items(&["a", "b", "c", "d"]);
        let mut after = before.clone();
        after[2]["color"] = json!("#0f0");
        let ItemsDelta::Changed { values, .. } = ItemsDelta::between(&after, &before) else {
            panic!("ids are unique, so this is a delta");
        };
        assert_eq!(values.len(), 1, "one item changed, one item stored");
    }

    #[test]
    fn items_without_unique_ids_are_kept_whole() {
        let before = vec![json!({"type":"stroke"}), json!({"type":"shape"})];
        let after = vec![json!({"type":"stroke"})];
        let delta = ItemsDelta::between(&after, &before);
        assert!(matches!(delta, ItemsDelta::Full(_)));
        assert_eq!(delta.apply(after), Some(before));
    }
}

#[cfg(test)]
mod missing_item_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_delta_that_cannot_find_an_item_refuses_instead_of_dropping_it() {
        let delta = ItemsDelta::Changed {
            order: vec!["a".into(), "ghost".into()],
            values: HashMap::new(),
        };
        assert_eq!(delta.apply(vec![json!({"id":"a"})]), None);
    }
}
