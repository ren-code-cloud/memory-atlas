//! Emulation of PostgreSQL jsonb object key ordering (length-then-bytes) for
//! the in-memory reference ledger. Real PG reorders keys this way at storage
//! time; byte-exact parity with the serde leverages inserting in that order.

use serde_json::Value;

pub fn to_jsonb_order(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(left, _), (right, _)| {
                left.len()
                    .cmp(&right.len())
                    .then_with(|| left.as_bytes().cmp(right.as_bytes()))
            });
            entries
                .into_iter()
                .map(|(key, value)| (key.clone(), to_jsonb_order(value)))
                .collect::<serde_json::Map<String, Value>>()
                .into()
        }
        Value::Array(items) => items
            .iter()
            .map(to_jsonb_order)
            .collect::<Vec<Value>>()
            .into(),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn object_keys_order_by_length_then_bytes() {
        let ordered = to_jsonb_order(&json!({
            "taskFingerprint": 1usize,
            "seqFirst": 2usize,
            "seqLastExclusive": 3usize,
            "assessmentFingerprint": 4usize,
            "assessmentVersion": 5usize,
            "artifact": { "z": 1usize, "yy": 2usize },
        }));
        let keys: Vec<&str> = ordered
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "artifact",
                "seqFirst",
                "taskFingerprint",
                "seqLastExclusive",
                "assessmentVersion",
                "assessmentFingerprint",
            ]
        );
        let artifact_keys: Vec<&str> = ordered
            .get("artifact")
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(artifact_keys, vec!["z", "yy"]);
    }

    #[test]
    fn arrays_keep_order_scalars_clone() {
        let ordered = to_jsonb_order(&json!([{ "bb": 1, "a": 2 }, "keep", 3]));
        assert_eq!(ordered, json!([{ "a": 2, "bb": 1 }, "keep", 3]),);
    }
}
