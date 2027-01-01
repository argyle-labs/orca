use super::*;

const SLUG: &str = "^[a-z0-9-]+$";

#[test]
fn chained_slug_rule() {
    let rule = Len(1..=64).and(Matches(SLUG)).and(NotIn(&["default"]));
    assert!(Rule::<str>::check(&rule, "web-1").is_ok());
    assert!(Rule::<str>::check(&rule, "").is_err());
    assert!(Rule::<str>::check(&rule, "Bad").is_err());
    assert!(Rule::<str>::check(&rule, "default").is_err());
    let schema = schema_of::<str>(&rule);
    assert_eq!(schema.get("maxLength"), Some(&serde_json::json!(64)));
    assert_eq!(schema.get("pattern"), Some(&serde_json::json!(SLUG)));
}

#[test]
fn range_bounds_and_sql() {
    let rule = Range(0u8..=100);
    assert!(rule.check(&100).is_ok());
    assert!(rule.check(&101).is_err());
    assert_eq!(
        Rule::<u8>::sql(&rule, "p").as_deref(),
        Some("p >= 0 AND p <= 100")
    );
}

#[test]
fn or_not_when_message() {
    let either = OneOf(&["a"]).or(OneOf(&["b"]));
    assert!(Rule::<str>::check(&either, "b").is_ok());
    assert!(Rule::<str>::check(&either, "c").is_err());
    assert!(Rule::<str>::check(&NonEmpty.not(), "").is_ok());
    let gated = NonEmpty.when(|s: &str| s.starts_with('x'));
    assert!(gated.check("").is_ok());
    let named = Rule::<str>::check(&NonEmpty.message("name it"), "").unwrap_err();
    assert_eq!(named.message, "name it");
}

#[test]
fn formats() {
    assert!(Email.check("a@b.io").is_ok() && Email.check("nope").is_err());
    assert!(Url.check("https://x.io/p").is_ok() && Url.check("x.io").is_err());
    assert!(Host.check("a.b-c.io").is_ok() && Host.check("-a").is_err());
    assert!(Cidr.check("10.0.0.0/8").is_ok() && Cidr.check("10.0.0.0/40").is_err());
    assert!(Mac.check("aa:bb:cc:dd:ee:ff").is_ok() && Mac.check("aa:bb").is_err());
    assert!(Duration.check("1h30m").is_ok() && Duration.check("h").is_err());
    assert!(Cron.check("*/5 * * * 1-5").is_ok() && Cron.check("61 * * * *").is_err());
    assert!(Semver.check("1.2.3-rc.1").is_ok() && Semver.check("1.02.3").is_err());
    assert!(Port.check(&443).is_ok() && Port.check(&0).is_err());
}

struct Window {
    start: u32,
    end: u32,
}

#[test]
fn before_names_the_field() {
    let rule = Before::new(
        FieldRef::new("start", |w: &Window| &w.start),
        FieldRef::new("end", |w: &Window| &w.end),
    );
    assert!(rule.check(&Window { start: 1, end: 2 }).is_ok());
    let err = rule.check(&Window { start: 3, end: 2 }).unwrap_err();
    assert_eq!(err.field_path(), "start");
}

#[orca_macros::object(plain, rules(Range(0u8..=100)))]
struct Percent(u8);

#[orca_macros::object(plain, rules(Before(start, end)))]
struct Span {
    start: u32,
    end: u32,
    #[orca(rules(Len(1..=8).and(Matches(SLUG))))]
    slug: String,
    #[orca(rules(Email))]
    contact: Option<String>,
    share: Percent,
}

fn span(slug: &str, share: u8) -> Span {
    Span {
        start: 1,
        end: 2,
        slug: slug.to_owned(),
        contact: None,
        share: Percent(share),
    }
}

#[test]
fn generated_validate_walks_fields_newtypes_and_object_rules() {
    assert!(span("ok", 5).validate().is_ok());
    assert_eq!(span("Bad!", 5).validate().unwrap_err().field_path(), "slug");
    assert_eq!(
        span("ok", 101).validate().unwrap_err().field_path(),
        "share.0"
    );
    let mut later = span("ok", 5);
    later.start = 9;
    assert_eq!(later.validate().unwrap_err().field_path(), "start");
    later.start = 1;
    later.contact = Some("nope".to_owned());
    assert_eq!(later.validate().unwrap_err().field_path(), "contact");
}

#[test]
fn rules_reach_the_schema() {
    let mut root = Schema::default();
    root.insert(
        "properties".to_owned(),
        serde_json::json!({"slug": {"type": "string"}}),
    );
    Span::rules_schema(&mut root);
    assert_eq!(root.get("properties").unwrap()["slug"]["maxLength"], 8);
    let mut percent = Schema::default();
    Percent::rules_schema(&mut percent);
    assert_eq!(percent.get("maximum"), Some(&serde_json::json!(100)));
}
