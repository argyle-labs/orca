use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;

#[derive(Debug, Clone, Copy)]
enum Direction {
    LegacyToUnix,
    UnixToLegacy,
}

#[derive(Debug, Clone, Copy)]
struct Fields {
    dom: usize,
    dow: usize,
}

const fn field_positions(fields: &[&str]) -> Option<Fields> {
    match fields.len() {
        5 => Some(Fields { dom: 2, dow: 4 }),
        6 | 7 => Some(Fields { dom: 3, dow: 5 }),
        _ => None,
    }
}

fn is_unrestricted(field: &str) -> bool {
    field == "*" || field == "?"
}

pub(crate) fn restricts_dom_and_dow(expr: &str) -> bool {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    field_positions(&fields).is_some_and(|p| {
        let restricted = |i: usize| fields.get(i).is_some_and(|f| !is_unrestricted(f));
        restricted(p.dom) && restricted(p.dow)
    })
}

fn has_numeric_day(field: &str, day: u8) -> bool {
    field
        .split([',', '-', '/'])
        .any(|t| t.parse::<u8>() == Ok(day))
}

fn shift_day(token: &str, direction: Direction) -> String {
    match (token.parse::<u8>(), direction) {
        (Ok(n @ 1..=7), Direction::LegacyToUnix) => (n - 1).to_string(),
        (Ok(n @ 0..=6), Direction::UnixToLegacy) => (n + 1).to_string(),
        (Ok(7), Direction::UnixToLegacy) => "1".to_owned(),
        _ => token.to_owned(),
    }
}

fn shift_base(base: &str, direction: Direction) -> String {
    match base.split_once('-') {
        Some((from, "7")) if matches!(direction, Direction::UnixToLegacy) => {
            format!("{}-7,1", shift_day(from, direction))
        }
        Some((from, to)) => format!(
            "{}-{}",
            shift_day(from, direction),
            shift_day(to, direction)
        ),
        None => shift_day(base, direction),
    }
}

fn shift_part(part: &str, direction: Direction) -> String {
    match part.split_once('/') {
        Some((base, step)) => format!("{}/{step}", shift_base(base, direction)),
        None => shift_base(part, direction),
    }
}

fn shift_dow_field(field: &str, direction: Direction) -> String {
    if matches!(direction, Direction::LegacyToUnix) && has_numeric_day(field, 0) {
        return field.to_owned();
    }
    field
        .split(',')
        .map(|part| shift_part(part, direction))
        .collect::<Vec<_>>()
        .join(",")
}

fn convert(expr: &str, direction: Direction) -> String {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    let Some(p) = field_positions(&fields) else {
        return expr.to_owned();
    };
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if i == p.dow {
                shift_dow_field(f, direction)
            } else {
                (*f).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn legacy_to_unix(expr: &str) -> String {
    convert(expr, Direction::LegacyToUnix)
}

pub(crate) fn unix_to_legacy(expr: &str) -> String {
    convert(expr, Direction::UnixToLegacy)
}

pub(crate) fn register(conn: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("orca_cron_dow_legacy_to_unix", 1, flags, |ctx| {
        Ok(legacy_to_unix(&ctx.get::<String>(0)?))
    })?;
    conn.create_scalar_function("orca_cron_dow_unix_to_legacy", 1, flags, |ctx| {
        Ok(unix_to_legacy(&ctx.get::<String>(0)?))
    })?;
    conn.create_scalar_function("orca_cron_restricts_dom_and_dow", 1, flags, |ctx| {
        Ok(restricts_dom_and_dow(&ctx.get::<String>(0)?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_numbers_shift_down_one() {
        assert_eq!(legacy_to_unix("0 4 * * 1"), "0 4 * * 0");
        assert_eq!(legacy_to_unix("0 4 * * 2-6"), "0 4 * * 1-5");
        assert_eq!(legacy_to_unix("0 4 * * 1,7"), "0 4 * * 0,6");
        assert_eq!(legacy_to_unix("0 0 4 * * 2-6/2"), "0 0 4 * * 1-5/2");
    }

    #[test]
    fn legacy_leaves_names_wildcards_and_nicknames() {
        assert_eq!(legacy_to_unix("0 4 * * MON-FRI"), "0 4 * * MON-FRI");
        assert_eq!(legacy_to_unix("0 4 * * *"), "0 4 * * *");
        assert_eq!(legacy_to_unix("@weekly"), "@weekly");
    }

    #[test]
    fn legacy_zero_was_already_unix_and_stays() {
        assert_eq!(legacy_to_unix("0 4 * * 0"), "0 4 * * 0");
    }

    #[test]
    fn unix_back_to_legacy_round_trips() {
        for expr in ["0 4 * * 1", "0 4 * * 2-6", "0 4 * * 1,7", "0 0 4 * * 2-6/2"] {
            assert_eq!(unix_to_legacy(&legacy_to_unix(expr)), expr);
        }
        assert_eq!(unix_to_legacy("0 4 * * 5-7"), "0 4 * * 6-7,1");
    }

    #[test]
    fn detects_both_day_fields_restricted() {
        assert!(restricts_dom_and_dow("0 4 13 * 5"));
        assert!(!restricts_dom_and_dow("0 4 * * 5"));
        assert!(!restricts_dom_and_dow("0 4 13 * *"));
        assert!(!restricts_dom_and_dow("@daily"));
    }

    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
    struct StoredSchedule {
        cron: String,
        review: Option<String>,
    }

    fn stored(conn: &Connection, name: &str) -> StoredSchedule {
        let raw: String = conn
            .query_row(
                "SELECT json FROM config_rows WHERE noun = 'schedule' AND name = ?1",
                [name],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn migration_rewrites_and_flags_stored_schedules() {
        let conn = crate::testing::test_conn().unwrap();
        for (name, cron) in [
            ("weekly", "0 4 * * 1"),
            ("both", "0 4 13 * 6"),
            ("daily", "0 3 * * *"),
        ] {
            conn.execute(
                "INSERT INTO config_rows (id, host_owner, noun, name, json, is_replica, updated_at, updated_by, uuidv7)
                 VALUES (?1, 'h', 'schedule', ?2, ?3, 0, '2026-12-18T00:00:00Z', 'test', ?1)",
                rusqlite::params![
                    utils::id::new(),
                    name,
                    format!(r#"{{"job":"host.backup.run","cron":"{cron}"}}"#)
                ],
            )
            .unwrap();
        }
        conn.execute_batch(include_str!(
            "../migrations/20261218000000__schedule_cron_unix_dow.up.sql"
        ))
        .unwrap();

        assert_eq!(stored(&conn, "weekly").cron, "0 4 * * 0");
        assert!(stored(&conn, "weekly").review.is_none());
        assert_eq!(stored(&conn, "both").cron, "0 4 13 * 5");
        assert!(stored(&conn, "both").review.is_some());
        assert_eq!(stored(&conn, "daily").cron, "0 3 * * *");

        conn.execute_batch(include_str!(
            "../migrations/20261218000000__schedule_cron_unix_dow.down.sql"
        ))
        .unwrap();
        assert_eq!(stored(&conn, "weekly").cron, "0 4 * * 1");
        assert!(stored(&conn, "both").review.is_none());
    }
}
