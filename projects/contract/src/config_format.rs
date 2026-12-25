use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::json::ConfigJson;

#[derive::snake_aliases]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "The identity of one declared object: the system that owns it, its noun and its name."
)]
pub struct ObjectKey {
    #[schemars(description = "Id of the owning system.")]
    pub host_owner: String,
    pub noun: String,
    pub name: String,
}

impl std::fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}/{}", self.host_owner, self.noun, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredObject {
    pub key: ObjectKey,
    pub body: ConfigJson,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One problem found in the config repo. Every problem is reported; nothing applies while any remain."
)]
pub struct FormatProblem {
    #[schemars(description = "Repo-relative path of the file.")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The object the problem is about, when it is about one.")]
    pub object: Option<ObjectKey>,
    pub message: String,
}

impl FormatProblem {
    pub fn file(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            object: None,
            message: message.into(),
        }
    }

    pub fn object(path: impl Into<String>, key: ObjectKey, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            object: Some(key),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatRead {
    pub objects: Vec<DeclaredObject>,
    pub problems: Vec<FormatProblem>,
}

pub trait ConfigFileFormat: Send + Sync {
    fn name(&self) -> &str;

    fn claims(&self, path: &Path) -> bool;

    fn read(&self, path: &Path, source: &str) -> FormatRead;

    fn write(&self, path: &Path, objects: &[DeclaredObject]) -> Option<String>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn ConfigFileFormat>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register(format: Arc<dyn ConfigFileFormat>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = format.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|f| f.name() == name) {
        *slot = format;
    } else {
        g.push(format);
    }
}

pub fn deregister(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|f| f.name() != name);
    before != g.len()
}

#[must_use]
pub fn formats() -> Vec<Arc<dyn ConfigFileFormat>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}
