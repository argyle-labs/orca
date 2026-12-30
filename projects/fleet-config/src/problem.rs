use crate::doc::Position;

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum ProblemKind {
    Io,
    Syntax,
    Shape,
    Unclaimed,
    PlaintextSecret,
    Symlink,
    NameMismatch,
    Conflict,
    ImpreciseKind,
    Settings,
    RedundantDefault,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum LintSeverity {
    Error,
    Warning,
}

impl ProblemKind {
    #[must_use]
    pub const fn severity(self) -> LintSeverity {
        match self {
            Self::ImpreciseKind | Self::RedundantDefault => LintSeverity::Warning,
            Self::Io
            | Self::Syntax
            | Self::Shape
            | Self::Unclaimed
            | Self::PlaintextSecret
            | Self::Symlink
            | Self::NameMismatch
            | Self::Conflict
            | Self::Settings => LintSeverity::Error,
        }
    }
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "One lint error, at a 1-based line and column of a file relative to the tree root."
)]
pub struct LintProblem {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub kind: ProblemKind,
    pub severity: LintSeverity,
    pub message: String,
}

impl LintProblem {
    #[must_use]
    pub fn at(file: &str, source: &str, offset: usize, kind: ProblemKind, message: String) -> Self {
        Self::located(file, Position::of(source, offset), kind, message)
    }

    fn located(file: &str, at: Position, kind: ProblemKind, message: String) -> Self {
        Self {
            file: file.to_owned(),
            line: at.line,
            column: at.column,
            kind,
            severity: kind.severity(),
            message,
        }
    }

    #[must_use]
    pub fn whole_file(file: &str, kind: ProblemKind, message: String) -> Self {
        Self::located(file, Position::START, kind, message)
    }

    #[must_use]
    pub fn from_toml(file: &str, source: &str, error: &toml::de::Error, kind: ProblemKind) -> Self {
        Self::located(
            file,
            Position::of_toml(source, error),
            kind,
            error.message().to_owned(),
        )
    }
}

impl std::fmt::Display for LintProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.severity {
            LintSeverity::Error => "",
            LintSeverity::Warning => "warning: ",
        };
        write!(
            f,
            "{}:{}:{}: {label}{}",
            self.file, self.line, self.column, self.message
        )
    }
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "Every problem found in a fleet config tree. The tree is clean when no problem is an error; warnings alone pass."
)]
pub struct LintReport {
    pub root: String,
    pub files: usize,
    pub problems: Vec<LintProblem>,
}

impl LintReport {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.errors() == 0
    }

    #[must_use]
    pub fn errors(&self) -> usize {
        self.problems
            .iter()
            .filter(|p| p.severity == LintSeverity::Error)
            .count()
    }
}
