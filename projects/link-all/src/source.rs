use std::fs;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt as _;
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::visit::Visit as _;
use syn::{Item, ItemFn, ItemMod, ItemTrait, Meta, ReturnType, Type, Visibility};

use crate::LinkResult;
use crate::cfg::{Cfg, lit_str};
use crate::cond::Cond;
use crate::usage::{ImportScope, MacroUsage, attrs};

#[derive(Default)]
pub(crate) struct SourceScan {
    pub(crate) links: Vec<(String, Cond)>,
    pub(crate) uses: Cond,
    pub(crate) files: Vec<PathBuf>,
    crates: Vec<String>,
}

#[derive(Clone)]
struct ModuleLocation {
    module: String,
    file: PathBuf,
    file_dir: PathBuf,
    child_dir: PathBuf,
    inline: bool,
    when: Cond,
}

fn parse(path: &Path) -> LinkResult<syn::File> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("link-all: cannot read {}: {e}", path.display()))?;
    syn::parse_file(&text).map_err(|e| format!("link-all: cannot parse {}: {e}", path.display()))
}

fn parent(path: &Path) -> LinkResult<PathBuf> {
    path.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("link-all: {} has no parent", path.display()))
}

pub(crate) fn scan(
    root: &Path,
    cfg: &Cfg<'_>,
    crates: Vec<String>,
    when: Cond,
) -> LinkResult<SourceScan> {
    let mut scan = SourceScan {
        crates,
        ..SourceScan::default()
    };
    let dir = parent(root)?;
    let at = ModuleLocation {
        module: String::new(),
        file: root.to_path_buf(),
        file_dir: dir.clone(),
        child_dir: dir,
        inline: false,
        when,
    };
    let items = scan.read(root)?;
    scan.items(&items, &at, cfg)?;
    Ok(scan)
}

impl SourceScan {
    fn read(&mut self, path: &Path) -> LinkResult<Vec<Item>> {
        self.files.push(path.to_path_buf());
        Ok(parse(path)?.items)
    }

    fn items(&mut self, items: &[Item], at: &ModuleLocation, cfg: &Cfg<'_>) -> LinkResult<()> {
        let crates = self.crates.clone();
        let scope = ImportScope::of(items, &crates);
        for item in items {
            let metas = cfg.effective(attrs(item), &at.file)?;
            let admitted = at.when.and(&cfg.admits(&metas, &at.file)?);
            if admitted.is_never() {
                continue;
            }
            if let Item::Mod(module) = item {
                for (_, when) in metas.iter().filter(|(meta, _)| scope.marks(meta)) {
                    self.uses = self.uses.or(&admitted.and(when));
                }
                let at = ModuleLocation {
                    when: admitted,
                    ..at.clone()
                };
                self.module(module, &metas, &at, cfg)?;
                continue;
            }
            let mut usage = MacroUsage::new(&scope, cfg, &at.file, at.when.clone());
            usage.visit_item(item);
            if let Some(error) = usage.error {
                return Err(error);
            }
            self.uses = self.uses.or(&usage.uses);
            if let Item::Trait(seam) = item {
                self.links.extend(
                    seam_link(seam, &metas, &scope, at, cfg)?
                        .map(|(link, when)| (link, admitted.and(&when))),
                );
            }
            if let Item::Fn(link) = item
                && is_domain_link(link)
            {
                self.links
                    .push((format!("{}::link()", at.module), admitted));
            }
        }
        Ok(())
    }

    fn module(
        &mut self,
        module: &ItemMod,
        metas: &[(Meta, Cond)],
        at: &ModuleLocation,
        cfg: &Cfg<'_>,
    ) -> LinkResult<()> {
        let mut rest = at.when.clone();
        for (meta, when) in metas
            .iter()
            .filter(|(meta, _)| meta.path().is_ident("path"))
        {
            let explicit = meta
                .require_name_value()
                .map_err(|e| format!("link-all: malformed #[path] in {}: {e}", at.file.display()))
                .and_then(|pair| lit_str(&pair.value, &at.file))?;
            let chosen = rest.and(when);
            rest = rest.and(&when.not());
            if !chosen.is_never() {
                let at = ModuleLocation {
                    when: chosen,
                    ..at.clone()
                };
                self.module_at(module, Some(&explicit), &at, cfg)?;
            }
        }
        if rest.is_never() {
            return Ok(());
        }
        let at = ModuleLocation {
            when: rest,
            ..at.clone()
        };
        self.module_at(module, None, &at, cfg)
    }

    fn module_at(
        &mut self,
        module: &ItemMod,
        explicit: Option<&str>,
        at: &ModuleLocation,
        cfg: &Cfg<'_>,
    ) -> LinkResult<()> {
        let name = module.ident.unraw().to_string();
        let path = format!("{}::{}", at.module, module.ident);
        if let Some((_, items)) = &module.content {
            let inner = ModuleLocation {
                module: path,
                file: at.file.clone(),
                file_dir: at.file_dir.clone(),
                child_dir: at.child_dir.join(explicit.unwrap_or(&name)),
                inline: true,
                when: at.when.clone(),
            };
            return self.items(items, &inner, cfg);
        }
        let file = match explicit {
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
        let items = self.read(&file)?;
        let inner = ModuleLocation {
            module: path,
            file,
            file_dir,
            child_dir,
            inline: false,
            when: at.when.clone(),
        };
        self.items(&items, &inner, cfg)
    }
}

fn seam_link(
    seam: &ItemTrait,
    metas: &[(Meta, Cond)],
    scope: &ImportScope<'_>,
    at: &ModuleLocation,
    cfg: &Cfg<'_>,
) -> LinkResult<Option<(String, Cond)>> {
    let Some((Meta::List(list), when)) = metas
        .iter()
        .find(|(meta, _)| scope.macro_name(meta.path()).as_deref() == Some("seam"))
    else {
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
    let gated = gate.map_or_else(Cond::always, |feature| cfg.feature(&feature));
    Ok(Some((
        format!(
            "{}::{}Seam::link()",
            at.module,
            orca_macros_impl::base_name(&seam.ident.to_string())
        ),
        when.and(&gated),
    )))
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
