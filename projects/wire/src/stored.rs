use serde::de::DeserializeOwned;
use serde_path_to_error::Segment;
use utils::json::ConfigJson;

type PathError = serde_path_to_error::Error<serde_json::Error>;

pub fn decode<T: DeserializeOwned>(row: &str, raw: &str) -> anyhow::Result<T> {
    let mut json: ConfigJson = serde_json::from_str(raw)?;
    let mut ignored = Vec::new();
    loop {
        match serde_path_to_error::deserialize::<_, T>(json.clone()) {
            Ok(value) => {
                if !ignored.is_empty() {
                    tracing::warn!(
                        row,
                        ?ignored,
                        "stored row carries fields this build does not read; ignoring them"
                    );
                }
                return Ok(value);
            }
            Err(e) if remove_unknown_field(&mut json, &e) => ignored.push(e.path().to_string()),
            Err(e) => anyhow::bail!("{}: {}", e.path(), e.inner()),
        }
    }
}

fn remove_unknown_field(json: &mut ConfigJson, err: &PathError) -> bool {
    let segments: Vec<&Segment> = err.path().iter().collect();
    let Some((Segment::Map { key }, parents)) = segments.split_last() else {
        return false;
    };
    if !err
        .inner()
        .to_string()
        .starts_with(&format!("unknown field `{key}`"))
    {
        return false;
    }
    let mut node = json;
    for segment in parents {
        let child = match segment {
            Segment::Map { key: field } => node
                .as_object_mut()
                .and_then(|fields| fields.get_mut(field)),
            Segment::Seq { index } => node.as_array_mut().and_then(|items| items.get_mut(*index)),
            Segment::Enum { .. } | Segment::Unknown => None,
        };
        let Some(child) = child else {
            return false;
        };
        node = child;
    }
    node.as_object_mut()
        .and_then(|fields| fields.remove(key))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive::orca_struct(args, no_clone, no_debug)]
    #[orca(default)]
    struct Settings {
        #[arg(long)]
        #[orca(description = "Kept.")]
        keep: Option<u32>,
        #[arg(skip)]
        #[orca(alias = "oldInner", description = "Nested.")]
        inner: Vec<Inner>,
    }

    #[derive::orca_struct(args, no_clone, no_debug)]
    #[orca(default)]
    struct Inner {
        #[arg(long)]
        #[orca(description = "Kept.")]
        name: String,
    }

    #[test]
    fn a_stored_row_with_removed_fields_still_decodes() {
        let raw = r#"{"keep":3,"gone":true,"inner":[{"name":"a","retired":1}],"later":{"x":1}}"#;
        let decoded: Settings = decode("t", raw).unwrap();
        assert_eq!(decoded.keep, Some(3));
        assert_eq!(decoded.inner.len(), 1);
        assert_eq!(decoded.inner.first().map(|i| i.name.as_str()), Some("a"));
    }

    #[test]
    fn aliases_are_read_not_dropped() {
        let decoded: Settings = decode("t", r#"{"oldInner":[{"name":"b"}]}"#).unwrap();
        assert_eq!(decoded.inner.first().map(|i| i.name.as_str()), Some("b"));
    }

    #[test]
    fn a_known_field_with_a_bad_value_is_still_refused() {
        let err = decode::<Settings>("t", r#"{"keep":"three","gone":1}"#).unwrap_err();
        assert!(err.to_string().contains("keep"), "{err}");
    }

    #[test]
    fn strict_decode_of_the_same_row_refuses_it() {
        assert!(serde_json::from_str::<Settings>(r#"{"gone":true}"#).is_err());
    }
}
