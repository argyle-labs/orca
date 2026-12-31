use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Atom {
    Feature(String),
    Cfg(String),
}

type Literal = (Atom, bool);
type Conjunction = BTreeSet<Literal>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Cond(BTreeSet<Conjunction>);

impl Cond {
    pub(crate) fn always() -> Self {
        Self(BTreeSet::from([Conjunction::new()]))
    }

    pub(crate) fn never() -> Self {
        Self::default()
    }

    pub(crate) fn when(atom: Atom) -> Self {
        Self(BTreeSet::from([Conjunction::from([(atom, true)])]))
    }

    pub(crate) fn is_never(&self) -> bool {
        self.0.is_empty()
    }

    fn is_always(&self) -> bool {
        self.0.contains(&Conjunction::new())
    }

    fn minimal(conjunctions: impl IntoIterator<Item = Conjunction>) -> Self {
        let consistent: Vec<Conjunction> = conjunctions
            .into_iter()
            .filter(|c| {
                !c.iter()
                    .any(|(atom, held)| c.contains(&(atom.clone(), !held)))
            })
            .collect();
        Self(
            consistent
                .iter()
                .filter(|c| !consistent.iter().any(|o| o != *c && o.is_subset(c)))
                .cloned()
                .collect(),
        )
    }

    pub(crate) fn or(&self, other: &Self) -> Self {
        Self::minimal(self.0.iter().chain(&other.0).cloned())
    }

    pub(crate) fn and(&self, other: &Self) -> Self {
        Self::minimal(
            self.0
                .iter()
                .flat_map(|a| other.0.iter().map(move |b| a.union(b).cloned().collect())),
        )
    }

    pub(crate) fn not(&self) -> Self {
        self.0.iter().fold(Self::always(), |acc, conjunction| {
            acc.and(&Self::minimal(
                conjunction
                    .iter()
                    .map(|(atom, held)| Conjunction::from([(atom.clone(), !held)])),
            ))
        })
    }

    pub(crate) fn implies(&self, other: &Self) -> bool {
        self.0
            .iter()
            .all(|c| other.0.iter().any(|o| o.is_subset(c)))
    }

    pub(crate) fn widen(&mut self, other: &Self) -> bool {
        let wider = self.or(other);
        let changed = wider != *self;
        *self = wider;
        changed
    }

    pub(crate) fn render(&self) -> Option<String> {
        if self.is_always() {
            return None;
        }
        let terms: Vec<String> = self.0.iter().map(render_conjunction).collect();
        Some(match terms.as_slice() {
            [single] => single.clone(),
            _ => format!("any({})", terms.join(", ")),
        })
    }
}

fn render_literal((atom, held): &Literal) -> String {
    let text = match atom {
        Atom::Feature(feature) => format!("feature = \"{feature}\""),
        Atom::Cfg(cfg) => cfg.clone(),
    };
    if *held { text } else { format!("not({text})") }
}

fn render_conjunction(conjunction: &Conjunction) -> String {
    let literals: Vec<String> = conjunction.iter().map(render_literal).collect();
    match literals.as_slice() {
        [single] => single.clone(),
        _ => format!("all({})", literals.join(", ")),
    }
}
