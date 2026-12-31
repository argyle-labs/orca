use std::fs;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt as _;
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Item, ItemFn, ItemMod, ItemTrait, Macro, Meta, ReturnType, Type, UseTree, Visibility,
};

use crate::Result;
use crate::cfg::{Cfg, lit_str, path_name};

const ORCA_CRATES: &[&str] = &["orca", "orca_macros"];
const SUBMITTING: &[&str] = &["object", "tool", "route"];

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) links: Vec<String>,
    pub(crate) uses_macros: bool,
}

struct Location {
    module: String,
    file: PathBuf,
    file_dir: PathBuf,
    child_dir: PathBuf,
    inline: bool,
}

fn parse(path: &Path) -> Result<syn::File> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("link-all: cannot read {}: {e}", path.display()))?;
    syn::parse_file(&text).map_err(|e| format!("link-all: cannot parse {}: {e}", path.display()))
}

fn parent(path: &Path) -> Result<PathBuf> {
    path.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("link-all: {} has no parent", path.display()))
}

pub(crate) fn scan(root: &Path, cfg: &Cfg<'_>) -> Result<Scan> {
    let mut scan = Scan::default();
    let dir = parent(root)?;
    let at = Location {
        module: String::new(),
        file: root.to_path_buf(),
        file_dir: dir.clone(),
        child_dir: dir,
        inline: false,
    };
    scan.items(&parse(root)?.items, &at, cfg)?;
    Ok(scan)
}

fn orca_attr(attr: &Attribute, names: &[&str]) -> bool {
    let segments: Vec<String> = attr
        .path()
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    matches!(segments.as_slice(), [krate, name] if ORCA_CRATES.contains(&krate.as_str()) && names.contains(&name.as_str()))
}

impl Visit<'_> for Scan {
    fn visit_attribute(&mut self, attr: &Attribute) {
        self.uses_macros |= orca_attr(attr, SUBMITTING)
            || (orca_attr(attr, &["seam"]) && matches!(attr.meta, Meta::List(_)));
    }

    fn visit_macro(&mut self, mac: &Macro) {
        self.uses_macros |= path_name(&mac.path) == "inventory::submit";
        visit::visit_macro(self, mac);
    }
}

impl Scan {
    fn items(&mut self, items: &[Item], at: &Location, cfg: &Cfg<'_>) -> Result<()> {
        for item in items {
            if !cfg.admits(attrs(item), &at.file)? {
                continue;
            }
            if let Item::Mod(module) = item {
                module.attrs.iter().for_each(|a| self.visit_attribute(a));
                self.module(module, at, cfg)?;
                continue;
            }
            self.visit_item(item);
            if let Item::Trait(seam) = item {
                self.links.extend(seam_link(seam, at, cfg)?);
            }
            if let Item::Fn(link) = item
                && is_domain_link(link)
            {
                self.links.push(format!("{}::link()", at.module));
            }
        }
        Ok(())
    }

    fn module(&mut self, module: &ItemMod, at: &Location, cfg: &Cfg<'_>) -> Result<()> {
        let name = module.ident.unraw().to_string();
        let path = format!("{}::{}", at.module, module.ident);
        let explicit = module
            .attrs
            .iter()
            .find(|attr| attr.path().is_ident("path"))
            .map(|attr| {
                attr.meta
                    .require_name_value()
                    .map_err(|e| {
                        format!("link-all: malformed #[path] in {}: {e}", at.file.display())
                    })
                    .and_then(|pair| lit_str(&pair.value, &at.file))
            })
            .transpose()?;
        if let Some((_, items)) = &module.content {
            let inner = Location {
                module: path,
                file: at.file.clone(),
                file_dir: at.file_dir.clone(),
                child_dir: at.child_dir.join(explicit.as_deref().unwrap_or(&name)),
                inline: true,
            };
            return self.items(items, &inner, cfg);
        }
        let file = match &explicit {
            Some(explicit) if at.inline => at.child_dir.join(explicit),
            Some(explicit) => at.file_dir.join(explicit),
            None => [
                at.child_dir.join(format!("{name}.rs")),
                at.child_dir.join(&name).join("mod.rs"),
            ]
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| {
                format!(
                    "link-all: module `{path}` declared in {} has no source file",
                    at.file.display()
                )
            })?,
        };
        let file_dir = parent(&file)?;
        let child_dir = if explicit.is_some() || file.ends_with("mod.rs") {
            file_dir.clone()
        } else {
            file_dir.join(&name)
        };
        let items = parse(&file)?.items;
        let inner = Location {
            module: path,
            file,
            file_dir,
            child_dir,
            inline: false,
        };
        self.items(&items, &inner, cfg)
    }
}

fn seam_link(seam: &ItemTrait, at: &Location, cfg: &Cfg<'_>) -> Result<Option<String>> {
    let Some(attr) = seam.attrs.iter().find(|attr| orca_attr(attr, &["seam"])) else {
        return Ok(None);
    };
    let Meta::List(list) = &attr.meta else {
        return Ok(None);
    };
    let args = list
        .parse_args_with(Punctuated::<Meta, Comma>::parse_terminated)
        .map_err(|e| {
            format!(
                "link-all: unreadable #[orca::seam] in {}: {e}",
                at.file.display()
            )
        })?;
    let registers = args.iter().any(|arg| match arg {
        Meta::List(list) => list.path.is_ident("bind"),
        Meta::NameValue(pair) => pair.path.is_ident("register"),
        Meta::Path(_) => false,
    });
    if !registers {
        return Ok(None);
    }
    let mut gate = None;
    for arg in &args {
        if let Meta::NameValue(pair) = arg
            && pair.path.is_ident("feature")
        {
            gate = Some(lit_str(&pair.value, &at.file)?);
        }
    }
    if gate.is_none() && !args.iter().any(|arg| arg.path().is_ident("path")) {
        gate = Some("in-process".to_owned());
    }
    Ok(gate
        .is_none_or(|feature| cfg.has_feature(&feature))
        .then(|| {
            format!(
                "{}::{}Seam::link()",
                at.module,
                orca_macros_impl::base_name(&seam.ident.to_string())
            )
        }))
}

macro_rules! attrs_of {
    ($item:expr, $($variant:ident),*) => {
        $(if let Item::$variant(inner) = $item {
            return &inner.attrs;
        })*
    };
}

fn attrs(item: &Item) -> &[Attribute] {
    attrs_of!(
        item,
        Const,
        Enum,
        ExternCrate,
        Fn,
        ForeignMod,
        Impl,
        Macro,
        Mod,
        Static,
        Struct,
        Trait,
        TraitAlias,
        Type,
        Union,
        Use
    );
    &[]
}

fn is_static_ref(ty: &Type, elem: impl Fn(&Type) -> bool) -> bool {
    matches!(ty, Type::Reference(r)
        if r.mutability.is_none()
            && r.lifetime.as_ref().is_some_and(|l| l.ident == "static")
            && elem(&r.elem))
}

fn is_domain_link(link: &ItemFn) -> bool {
    matches!(link.vis, Visibility::Public(_))
        && link.sig.ident == "link"
        && link.sig.inputs.is_empty()
        && matches!(&link.sig.output, ReturnType::Type(_, ty) if is_static_ref(ty, |slice| {
            matches!(slice, Type::Slice(s) if is_static_ref(&s.elem, |s| matches!(s, Type::Path(p) if p.path.is_ident("str"))))
        }))
}

pub(crate) fn anchored_by_hand(lib: &Path) -> Result<Vec<String>> {
    Ok(parse(lib)?
        .items
        .iter()
        .filter_map(|item| {
            if let Item::Use(item) = item
                && !item.attrs.iter().any(|a| a.path().is_ident("cfg"))
                && let UseTree::Rename(rename) = &item.tree
                && rename.rename == "_"
            {
                return Some(rename.ident.to_string());
            }
            None
        })
        .collect())
}
