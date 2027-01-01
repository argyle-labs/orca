#[orca::object(copy, rename_all = "lowercase")]
pub enum FsNodeKind {
    File,
    Dir,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub size: Option<u64>,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct FsTreeNode {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub order: Option<u32>,
    pub children: Option<Vec<Self>>,
}

#[orca::object(verbatim, no_clone)]
pub struct FsSearchMatch {
    pub line: u32,
    pub text: String,
}

#[orca::object(verbatim, no_clone)]
pub struct FsSearchHit {
    pub root: String,
    pub path: String,
    pub matches: Vec<FsSearchMatch>,
}

#[orca::object(aliases = snake, no_clone)]
pub struct FsRootEntry {
    pub name: String,
    pub path: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub enabled: bool,
    pub exists: bool,
    pub file_count: u32,
}

#[orca::object(verbatim, no_clone)]
pub struct FsStatOutput {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub size: u64,
    pub exists: bool,
}
