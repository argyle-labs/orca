use super::*;

fn in_db(test: impl FnOnce()) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    drop(db::open_unencrypted(&path).unwrap());
    db::with_thread_db_path(&path, test);
}

#[test]
fn get_set_delete() {
    in_db(|| {
        assert!(get("my.flag").unwrap().is_none());
        set("my.flag", "enabled").unwrap();
        assert_eq!(get("my.flag").unwrap().as_deref(), Some("enabled"));
        set("my.flag", "disabled").unwrap();
        assert_eq!(get("my.flag").unwrap().as_deref(), Some("disabled"));
        assert!(delete("my.flag").unwrap());
        assert!(get("my.flag").unwrap().is_none());
        assert!(!delete("my.flag").unwrap());
    });
}

#[test]
fn list_prefix_is_exact_and_case_sensitive() {
    in_db(|| {
        set("foo.a", "1").unwrap();
        set("foo.b", "2").unwrap();
        set("FOO.c", "3").unwrap();
        set("foo_d", "4").unwrap();
        assert_eq!(
            list_prefix("foo.").unwrap(),
            [
                ("foo.a".to_owned(), "1".to_owned()),
                ("foo.b".to_owned(), "2".to_owned())
            ]
        );
    });
}

#[test]
fn secrets_and_their_previous_and_marker_live_under_the_secret_prefix() {
    in_db(|| {
        secret::set("k", "v").unwrap();
        secret::previous_set("k", "old").unwrap();
        secret::restore_marker_set("k", "m").unwrap();
        let keys: Vec<String> = list_prefix("secrets.")
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            keys,
            ["secrets.k", "secrets.k#previous", "secrets.k#restore"]
        );
        assert!(secret::delete("k").unwrap());
        assert!(secret::previous_delete("k").unwrap());
        assert!(secret::restore_marker_delete("k").unwrap());
        assert_eq!(secret::get("k").unwrap(), None);
        assert_eq!(secret::previous_get("k").unwrap(), None);
        assert_eq!(secret::restore_marker_get("k").unwrap(), None);
    });
}

#[test]
fn mask_key_shows_only_the_ends_of_long_keys() {
    let masked = mask_key("sk-ant-api03-abcdefghijklmnopqrstuvwxyz");
    assert!(masked.starts_with("sk-ant-a") && masked.ends_with("wxyz") && masked.contains('…'));
    assert_eq!(mask_key("abcdefghijkl"), "****");
    assert_eq!(mask_key(""), "****");
    assert_eq!(mask_key("abcdefghijklm"), "abcdefgh…jklm");
}

#[test]
fn looks_like_anthropic_accepts_real_format() {
    assert!(looks_like_anthropic_key("sk-ant-api03-xyz"));
    assert!(!looks_like_anthropic_key("sk-1234"));
}
