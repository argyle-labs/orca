use contract::tz::Tz;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestTz {
    pub id: String,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TzAction {
    Set { id: String, from: String, to: Tz },
    Unknown { id: String },
}

fn same_zone(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

#[must_use]
pub fn plan(desired: Tz, observed: &[GuestTz]) -> Vec<TzAction> {
    observed
        .iter()
        .filter_map(|g| match g.timezone.as_deref() {
            Some(tz) if tz.trim().is_empty() => Some(TzAction::Set {
                id: g.id.clone(),
                from: "(empty)".to_owned(),
                to: desired,
            }),
            Some(tz) if same_zone(tz, desired.name()) => None,
            Some(tz) => Some(TzAction::Set {
                id: g.id.clone(),
                from: tz.trim().to_owned(),
                to: desired,
            }),
            None => Some(TzAction::Unknown { id: g.id.clone() }),
        })
        .collect()
}

#[must_use]
pub fn drifted(actions: &[TzAction]) -> Vec<&TzAction> {
    actions
        .iter()
        .filter(|a| matches!(a, TzAction::Set { .. }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz(id: &str, zone: Option<&str>) -> GuestTz {
        GuestTz {
            id: id.to_owned(),
            timezone: zone.map(str::to_owned),
        }
    }

    #[test]
    fn the_node_14_adak_drift_is_planned_with_its_origin_recorded() {
        let got = plan(Tz::AmericaDenver, &[tz("110", Some("America/Adak"))]);
        assert_eq!(
            got,
            vec![TzAction::Set {
                id: "110".into(),
                from: "America/Adak".into(),
                to: Tz::AmericaDenver,
            }],
            "the plan must record what it is changing FROM"
        );
    }

    #[test]
    fn a_converged_fleet_plans_nothing() {
        let fleet: Vec<GuestTz> = ["100", "107", "113", "117"]
            .iter()
            .map(|id| tz(id, Some("America/Denver")))
            .collect();
        assert_eq!(plan(Tz::AmericaDenver, &fleet), vec![]);
    }

    #[test]
    fn an_unreadable_zone_is_unknown_not_a_set() {
        let got = plan(Tz::AmericaDenver, &[tz("999", None)]);
        assert_eq!(got, vec![TzAction::Unknown { id: "999".into() }]);
    }

    #[test]
    fn an_empty_zone_file_is_drift_not_unknown() {
        let got = plan(Tz::AmericaDenver, &[tz("113", Some(""))]);
        assert_eq!(
            got,
            vec![TzAction::Set {
                id: "113".into(),
                from: "(empty)".into(),
                to: Tz::AmericaDenver,
            }]
        );
    }

    #[test]
    fn whitespace_and_case_differences_are_not_drift() {
        for zone in ["America/Denver\n", " America/Denver ", "america/denver"] {
            assert_eq!(
                plan(Tz::AmericaDenver, &[tz("1", Some(zone))]),
                vec![],
                "{zone:?} must not be treated as drift"
            );
        }
    }

    #[test]
    fn a_genuinely_different_zone_is_still_caught() {
        assert_eq!(plan(Tz::AmericaDenver, &[tz("1", Some("UTC"))]).len(), 1);
        assert_eq!(
            plan(Tz::AmericaDenver, &[tz("1", Some("America/New_York"))]).len(),
            1
        );
    }

    #[test]
    fn a_mixed_fleet_plans_only_what_needs_changing_in_input_order() {
        let fleet = vec![
            tz("100", Some("America/Denver")),
            tz("107", Some("UTC")),
            tz("108", None),
            tz("110", Some("America/Adak")),
        ];
        let got = plan(Tz::AmericaDenver, &fleet);
        assert_eq!(got.len(), 3);
        assert!(matches!(&got[0], TzAction::Set { id, .. } if id == "107"));
        assert!(matches!(&got[1], TzAction::Unknown { id } if id == "108"));
        assert!(matches!(&got[2], TzAction::Set { id, .. } if id == "110"));
        assert_eq!(drifted(&got).len(), 2);
    }

    #[test]
    fn an_empty_fleet_plans_nothing() {
        assert_eq!(plan(Tz::AmericaDenver, &[]), vec![]);
    }
}
