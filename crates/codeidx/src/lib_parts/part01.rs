use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;

/// Directories that are never source: build output, version control, scratch, dependencies.
const SKIP_DIRS: &[&str] = &[
    "target",
    ".git",
    "_tmp",
    "node_modules",
    "dist",
    "build",
    "vendor",
    ".cargo",
];

/// One definition found in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolDef {
    /// Qualified path inside the file, e.g. `store::schema::ENTITY` or `Foo::bar`.
    pub path: String,
    /// `fn` `method` `struct` `enum` `variant` `trait` `impl` `const` `static` `type` `mod`.
    /// Owned, not `&'static str`: the facts are persisted (serde) and a borrowed `'static` str cannot be
    /// deserialised from a buffer.
    pub kind: String,
    /// 1-based line of the definition.
    pub line: usize,
}

/// One call made inside a function body. `name` is the final segment only — resolution against the
/// repo's symbol table happens in the caller so the extractor stays a pure per-file function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    /// Qualified path of the function the call appears in.
    pub caller: String,
    /// Final segment of the callee path, or the method name.
    pub name: String,
    pub line: usize,
    /// true for `x.name(...)`, false for `name(...)` / `path::name(...)`.
    pub method: bool,
}

/// One `use` declaration, as the module string it names (`crate::foo::bar`, `serde::Serialize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSite {
    pub module: String,
    pub line: usize,
}

/// An enum variant, which is a `case_of` its enum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseSite {
    pub variant: String,
    pub enum_name: String,
    pub line: usize,
}

/// Everything one file contributes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileFacts {
    /// Path relative to the repository root, forward slashes.
    pub rel: String,
    pub sha256: String,
    pub symbols: Vec<SymbolDef>,
    pub calls: Vec<CallSite>,
    pub imports: Vec<ImportSite>,
    pub cases: Vec<CaseSite>,
}

impl FileFacts {
    /// The definition count the index reports (`defs`): symbols other than enum variants.
    pub fn defs(&self) -> usize {
        self.symbols.iter().filter(|s| s.kind != "variant").count()
    }
}

/// SHA-256 of the bytes, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The module path a file contributes, derived from its path relative to `src/`.
///
/// `crates/x/src/lib.rs` → `[]`; `crates/x/src/foo/mod.rs` → `[foo]`; `crates/x/src/foo/bar.rs` → `[foo, bar]`.
pub fn module_of(rel: &str) -> Vec<String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let after_src = match parts.iter().position(|p| *p == "src") {
        Some(i) => &parts[i + 1..],
        None => &parts[..],
    };
    let mut mods: Vec<String> = after_src.iter().map(|s| s.to_string()).collect();
    if let Some(last) = mods.last_mut()
        && let Some(stem) = last.strip_suffix(".rs")
    {
        *last = stem.to_string();
    }
    match mods.last().map(String::as_str) {
        Some("mod") | Some("lib") | Some("main") => {
            mods.pop();
        }
        _ => {}
    }
    mods
}

/// Walk `root` for `.rs` files, skipping build output and scratch. Returns sorted repo-relative paths.
pub fn walk_rust(root: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    walk_into(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

fn walk_into(root: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name != "." {
            continue;
        }
        let path: PathBuf = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            if SKIP_DIRS.contains(&name.as_ref()) {
                continue;
            }
            walk_into(root, &path, out)?;
        } else if meta.is_file()
            && name.ends_with(".rs")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

/// Parse one Rust file into facts. A file that does not parse yields its hash and no symbols — the
/// caller reports it, because silently indexing a broken file as empty is how an index lies.
/// F07a (Opus full-codebase review 2026-12-16): the parse with its error — a file that does not
/// parse must NOT be reported as an empty fact set (that wiped its subgraph and inbound edges and
/// stamped it current). Callers skip the file and keep its previous facts.
pub fn try_parse_rust(rel: &str, source: &str) -> std::result::Result<FileFacts, syn::Error> {
    try_parse_rust_body(rel, source)
}

fn try_parse_rust_body(rel: &str, source: &str) -> std::result::Result<FileFacts, syn::Error> {
    let sha256 = sha256_hex(source.as_bytes());
    let mut facts = FileFacts {
        rel: rel.to_string(),
        sha256,
        symbols: Vec::new(),
        calls: Vec::new(),
        imports: Vec::new(),
        cases: Vec::new(),
    };
    let file = syn::parse_file(source)?;
    let modprefix = module_of(rel).join("::");
    let mut cx = Cx {
        modprefix,
        facts: &mut facts,
        stack: Vec::new(),
    };
    for item in &file.items {
        cx.item(item);
    }
    Ok(facts)
}

pub fn parse_rust(rel: &str, source: &str) -> FileFacts {
    try_parse_rust(rel, source).unwrap_or_else(|_| FileFacts {
        rel: rel.to_string(),
        sha256: sha256_hex(source.as_bytes()),
        symbols: Vec::new(),
        calls: Vec::new(),
        imports: Vec::new(),
        cases: Vec::new(),
    })
}

struct Cx<'a> {
    modprefix: String,
    facts: &'a mut FileFacts,
    /// Enclosing qualified paths, innermost last.
    stack: Vec<String>,
}
