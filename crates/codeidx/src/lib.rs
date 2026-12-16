//! Rust source extraction for amem's code graph (spec-33 / NEED-006).
//!
//! Pure: reads files, parses them with `syn`, returns facts. No store, no network, no node/python.
//! The identity rules are the spec's: a symbol is `module::path` inside its file (the store prefixes
//! `repo:path::`), never a line number and never a hash — line and hash are attributes here.
//!
//! What it extracts: definitions (fn, struct, enum, variant, trait, impl method, const, static, type,
//! mod), the calls each function makes (by final name; the store resolves them against the whole repo),
//! `use` imports, and enum variants as `case_of` their enum.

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

impl<'a> Cx<'a> {
    fn qualify(&self, name: &str) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if !self.modprefix.is_empty() {
            // modprefix may be "a::b"; push as one segment so joining stays simple
            parts.push(&self.modprefix);
        }
        for s in &self.stack {
            parts.push(s);
        }
        parts.push(name);
        parts.join("::")
    }

    fn line(&self, span: proc_macro2::Span) -> usize {
        span.start().line
    }

    fn push(&mut self, path: String, kind: &'static str, span: proc_macro2::Span) {
        let line = self.line(span);
        self.facts.symbols.push(SymbolDef {
            path,
            kind: kind.to_string(),
            line,
        });
    }

    fn item(&mut self, item: &syn::Item) {
        match item {
            syn::Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                let q = self.qualify(&name);
                self.push(q.clone(), "fn", f.sig.ident.span());
                self.stack.push(name);
                self.visit_block(&f.block);
                self.stack.pop();
            }
            syn::Item::Struct(s) => {
                let name = s.ident.to_string();
                let kind = "struct";
                self.push(self.qualify(&name), kind, s.ident.span());
            }
            syn::Item::Enum(e) => {
                let name = e.ident.to_string();
                self.push(self.qualify(&name), "enum", e.ident.span());
                for v in &e.variants {
                    let vn = v.ident.to_string();
                    let vq = self.qualify(&format!("{name}::{vn}"));
                    self.push(vq, "variant", v.ident.span());
                    self.facts.cases.push(CaseSite {
                        variant: vn,
                        enum_name: name.clone(),
                        line: self.line(v.ident.span()),
                    });
                }
            }
            syn::Item::Union(u) => {
                let name = u.ident.to_string();
                self.push(self.qualify(&name), "struct", u.ident.span());
            }
            syn::Item::Trait(t) => {
                let name = t.ident.to_string();
                self.push(self.qualify(&name), "trait", t.ident.span());
                self.stack.push(name);
                for it in &t.items {
                    if let syn::TraitItem::Fn(f) = it {
                        let m = f.sig.ident.to_string();
                        self.push(self.qualify(&m), "method", f.sig.ident.span());
                    }
                }
                self.stack.pop();
            }
            syn::Item::Impl(i) => {
                let ty = type_name(&i.self_ty);
                if !ty.is_empty() {
                    self.push(self.qualify(&ty), "impl", i.self_ty.span());
                    self.stack.push(ty);
                    for it in &i.items {
                        if let syn::ImplItem::Fn(f) = it {
                            let m = f.sig.ident.to_string();
                            let q = self.qualify(&m);
                            self.push(q, "method", f.sig.ident.span());
                            self.stack.push(m);
                            self.visit_block(&f.block);
                            self.stack.pop();
                        }
                    }
                    self.stack.pop();
                }
            }
            syn::Item::Const(c) => {
                let name = c.ident.to_string();
                self.push(self.qualify(&name), "const", c.ident.span());
            }
            syn::Item::Static(s) => {
                let name = s.ident.to_string();
                self.push(self.qualify(&name), "static", s.ident.span());
            }
            syn::Item::Type(t) => {
                let name = t.ident.to_string();
                self.push(self.qualify(&name), "type", t.ident.span());
            }
            syn::Item::Mod(m) => {
                let name = m.ident.to_string();
                self.push(self.qualify(&name), "mod", m.ident.span());
                if let Some((_, items)) = &m.content {
                    self.stack.push(name);
                    for it in items {
                        self.item(it);
                    }
                    self.stack.pop();
                }
            }
            syn::Item::Use(u) => {
                let mut paths = Vec::new();
                collect_use(&u.tree, String::new(), &mut paths);
                for module in paths {
                    self.facts.imports.push(ImportSite {
                        module,
                        line: self.line(u.span()),
                    });
                }
            }
            _ => {}
        }
    }

    /// Walk a block for calls, nested fns and inline modules.
    fn visit_block(&mut self, block: &syn::Block) {
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
        }
    }

    fn visit_stmt(&mut self, stmt: &syn::Stmt) {
        match stmt {
            syn::Stmt::Item(it) => self.item(it),
            syn::Stmt::Expr(e, _) => self.visit_expr(e),
            syn::Stmt::Local(l) => {
                if let Some(init) = &l.init {
                    self.visit_expr(&init.expr);
                }
            }
            syn::Stmt::Macro(m) => self.visit_macro(&m.mac),
        }
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        // F9-next (2026-12-16): a call inside a macro body (`format!("{}.patch", run8(run))`,
        // `assert_eq!(x, rp(&s))`) is still a call. The old text scan looked for `name(` in the token
        // stream's Display form — which puts a space between every token (`run8 (run)`), so it matched
        // nothing with arguments and the F15 sample missed `post::cleanup -> post::run8` and the
        // `tests::mixed_t` helpers. Parse the tokens as a comma-separated expression list instead
        // (syn keeps the original spans, so the call site's line is right). Macro bodies that are not
        // an expression list (`matches!` patterns, item-generating macros) fall back to the old scan.
        if let Ok(exprs) = syn::parse::Parser::parse2(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
            mac.tokens.clone(),
        ) {
            for e in exprs {
                self.visit_expr(&e);
            }
            return;
        }
        let tokens = mac.tokens.to_string();
        let caller = self.stack.last().cloned().unwrap_or_default();
        let caller_q = self.current_caller();
        if caller.is_empty() && caller_q.is_empty() {
            return;
        }
        for seg in tokens.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if seg.is_empty() || seg.len() < 3 {
                continue;
            }
            // a macro body mentioning a name is a weak signal; only record names that look called
            if tokens.contains(&format!("{seg}(")) && !is_keyword(seg) && self.is_known_name(seg) {
                self.facts.calls.push(CallSite {
                    caller: caller_q.clone(),
                    name: seg.to_string(),
                    line: self.line(mac.span()),
                    method: false,
                });
            }
        }
    }

    fn is_known_name(&self, _name: &str) -> bool {
        // resolution happens later against the whole repo; accept now, filter then
        true
    }

    fn current_caller(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if !self.modprefix.is_empty() {
            parts.push(&self.modprefix);
        }
        for s in &self.stack {
            parts.push(s);
        }
        parts.join("::")
    }

    fn visit_expr(&mut self, expr: &syn::Expr) {
        match expr {
            syn::Expr::Call(c) => {
                if let Some(name) = path_last_ident(&c.func) {
                    let caller = self.current_caller();
                    self.facts.calls.push(CallSite {
                        caller,
                        name,
                        line: self.line(c.span()),
                        method: false,
                    });
                }
                for a in &c.args {
                    self.visit_expr(a);
                }
                self.visit_expr(&c.func);
            }
            syn::Expr::MethodCall(m) => {
                let caller = self.current_caller();
                self.facts.calls.push(CallSite {
                    caller,
                    name: m.method.to_string(),
                    line: self.line(m.method.span()),
                    method: true,
                });
                self.visit_expr(&m.receiver);
                for a in &m.args {
                    self.visit_expr(a);
                }
            }
            syn::Expr::Block(b) => self.visit_block(&b.block),
            syn::Expr::If(i) => {
                self.visit_expr(&i.cond);
                self.visit_block(&i.then_branch);
                if let Some((_, e)) = &i.else_branch {
                    self.visit_expr(e);
                }
            }
            syn::Expr::Match(m) => {
                self.visit_expr(&m.expr);
                for arm in &m.arms {
                    // The GUARD is a call site too: `Err(e) if is_cross_device(&e) => …` was invisible
                    // before (2026-12-16, F9): the guard expression was never visited.
                    if let Some((_, guard)) = &arm.guard {
                        self.visit_expr(guard);
                    }
                    self.visit_expr(&arm.body);
                }
            }
            syn::Expr::Loop(l) => self.visit_block(&l.body),
            syn::Expr::While(w) => {
                self.visit_expr(&w.cond);
                self.visit_block(&w.body);
            }
            syn::Expr::ForLoop(f) => {
                self.visit_expr(&f.expr);
                self.visit_block(&f.body);
            }
            syn::Expr::Closure(c) => self.visit_expr(&c.body),
            syn::Expr::Async(a) => self.visit_block(&a.block),
            syn::Expr::Unsafe(u) => self.visit_block(&u.block),
            syn::Expr::Try(t) => self.visit_expr(&t.expr),
            syn::Expr::Await(a) => self.visit_expr(&a.base),
            syn::Expr::Unary(u) => self.visit_expr(&u.expr),
            syn::Expr::Binary(b) => {
                self.visit_expr(&b.left);
                self.visit_expr(&b.right);
            }
            syn::Expr::Reference(r) => self.visit_expr(&r.expr),
            syn::Expr::Paren(p) => self.visit_expr(&p.expr),
            syn::Expr::Group(g) => self.visit_expr(&g.expr),
            syn::Expr::Return(r) => {
                if let Some(e) = &r.expr {
                    self.visit_expr(e);
                }
            }
            syn::Expr::Struct(s) => {
                for f in &s.fields {
                    self.visit_expr(&f.expr);
                }
            }
            syn::Expr::Array(a) => {
                for e in &a.elems {
                    self.visit_expr(e);
                }
            }
            syn::Expr::Tuple(t) => {
                for e in &t.elems {
                    self.visit_expr(e);
                }
            }
            syn::Expr::Range(r) => {
                if let Some(a) = &r.start {
                    self.visit_expr(a);
                }
                if let Some(b) = &r.end {
                    self.visit_expr(b);
                }
            }
            syn::Expr::Let(l) => self.visit_expr(&l.expr),
            syn::Expr::Macro(m) => self.visit_macro(&m.mac),
            // F9-next (2026-12-16): the variants below were missing and fell into `_ => {}`, so their
            // whole subtree was invisible — `s.cursor = ... .map_or(s.cursor, |r| last_seq(&r));` is an
            // `Expr::Assign`, and that skipped RHS was the last F15 miss
            // (`loopstep::step -> loopstep::last_seq`).
            syn::Expr::Assign(a) => {
                self.visit_expr(&a.left);
                self.visit_expr(&a.right);
            }
            syn::Expr::Cast(c) => self.visit_expr(&c.expr),
            syn::Expr::Field(f) => self.visit_expr(&f.base),
            syn::Expr::Index(i) => {
                self.visit_expr(&i.expr);
                self.visit_expr(&i.index);
            }
            syn::Expr::Repeat(r) => {
                self.visit_expr(&r.expr);
                self.visit_expr(&r.len);
            }
            syn::Expr::Break(b) => {
                if let Some(e) = &b.expr {
                    self.visit_expr(e);
                }
            }
            _ => {}
        }
    }
}

fn is_keyword(s: &str) -> bool {
    matches!(
        s,
        "if" | "else"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "return"
            | "let"
            | "fn"
            | "pub"
            | "use"
            | "mod"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "const"
            | "static"
            | "type"
            | "where"
            | "self"
            | "Self"
            | "super"
            | "crate"
            | "as"
            | "in"
            | "move"
            | "ref"
            | "mut"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
            | "true"
            | "false"
            | "assert"
            | "assert_eq"
            | "assert_ne"
            | "vec"
            | "format"
            | "println"
            | "eprintln"
            | "write"
            | "writeln"
            | "panic"
            | "todo"
            | "unreachable"
            | "matches"
            | "drop"
            | "clone"
            | "into"
            | "from"
            | "default"
            | "new"
    )
}

fn path_last_ident(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Expr::Paren(p) => path_last_ident(&p.expr),
        _ => None,
    }
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(p) => p
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default(),
        syn::Type::Reference(r) => type_name(&r.elem),
        _ => String::new(),
    }
}

fn collect_use(tree: &syn::UseTree, prefix: String, out: &mut Vec<String>) {
    match tree {
        syn::UseTree::Path(p) => {
            let seg = p.ident.to_string();
            let next = if prefix.is_empty() {
                seg
            } else {
                format!("{prefix}::{seg}")
            };
            collect_use(&p.tree, next, out);
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.to_string();
            let full = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}::{name}")
            };
            out.push(full);
        }
        syn::UseTree::Rename(r) => {
            let name = r.ident.to_string();
            let full = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}::{name}")
            };
            out.push(full);
        }
        syn::UseTree::Group(g) => {
            for t in &g.items {
                collect_use(t, prefix.clone(), out);
            }
        }
        syn::UseTree::Glob(_) => {
            if !prefix.is_empty() {
                out.push(format!("{prefix}::*"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_in_a_match_guard_is_recorded() {
        // F9-next (2026-12-16): `Err(e) if is_cross_device(&e) => …` was invisible — the arm guard was
        // never visited, so orki's callers of `is_cross_device` had a caller the amem graph did not know.
        let f = parse_rust(
            "crates/x/src/gc.rs",
            "fn is_cross_device(e: i32) -> bool { e == 1 }\n\
             pub fn retire(e: i32) -> i32 {\n\
                 match e {\n\
                     x if is_cross_device(x) => 1,\n\
                     _ => 0,\n\
                 }\n\
             }\n",
        );
        assert!(
            f.calls
                .iter()
                .any(|c| c.name == "is_cross_device" && c.caller.ends_with("retire")),
            "the guard call must be recorded; calls: {:?}",
            f.calls
        );
    }

    #[test]
    fn a_call_inside_a_macro_argument_is_recorded() {
        // F9-next (2026-12-16): the old macro scan looked for `name(` in the token stream's Display form,
        // which separates every token with a space (`run8 (run)`) — a call with arguments inside a macro
        // was never seen (F15 misses: post::cleanup -> post::run8, tests::mixed_t helpers).
        let f = parse_rust(
            "crates/orki/src/post.rs",
            "pub fn run8(run: u32) -> String { run.to_string() }\n\
             pub fn cleanup(run: u32) -> String {\n\
                 format!(\"{}.patch\", run8(run))\n\
             }\n",
        );
        assert!(
            f.calls
                .iter()
                .any(|c| c.name == "run8" && c.caller.ends_with("cleanup")),
            "a call inside a macro argument must be recorded; calls: {:?}",
            f.calls
        );
        // the control: the macro argument that is only a literal is not a call
        assert!(
            !f.calls
                .iter()
                .any(|c| c.name == "format" || c.name == "patch"),
            "no bogus call from the literal: {:?}",
            f.calls
        );
    }

    #[test]
    fn a_call_in_an_assignment_rhs_closure_is_recorded() {
        // F9-next (2026-12-16): `Expr::Assign` was not handled, so the whole RHS of an assignment was
        // skipped — the last F15 miss (`loopstep::step -> loopstep::last_seq`).
        let f = parse_rust(
            "crates/orki/src/loopstep.rs",
            "fn last_seq(r: &[u32]) -> u32 { r.len() as u32 }\n\
             pub fn step(v: Vec<u32>, cur: u32) -> u32 {\n\
                 let mut s = cur;\n\
                 s = v.first().map_or(s, |r| last_seq(&[*r]));\n\
                 s\n\
             }\n",
        );
        assert!(
            f.calls
                .iter()
                .any(|c| c.name == "last_seq" && c.caller.ends_with("step")),
            "a call in the RHS closure of an assignment must be recorded; calls: {:?}",
            f.calls
        );
    }

    #[test]
    fn module_of_strips_src_and_handles_mod_lib_main() {
        assert_eq!(module_of("crates/x/src/lib.rs"), Vec::<String>::new());
        assert_eq!(module_of("crates/x/src/foo/mod.rs"), vec!["foo"]);
        assert_eq!(module_of("crates/x/src/foo/bar.rs"), vec!["foo", "bar"]);
    }

    #[test]
    fn a_file_yields_defs_and_a_call_from_a_fn() {
        let src = r#"
pub fn alpha() { beta(); }
pub fn beta() {}
"#;
        let f = parse_rust("crates/x/src/lib.rs", src);
        let paths: Vec<&str> = f.symbols.iter().map(|s| s.path.as_str()).collect();
        assert!(paths.contains(&"alpha"), "{paths:?}");
        assert!(paths.contains(&"beta"), "{paths:?}");
        let calls: Vec<(&str, &str)> = f
            .calls
            .iter()
            .map(|c| (c.caller.as_str(), c.name.as_str()))
            .collect();
        assert!(calls.contains(&("alpha", "beta")), "{calls:?}");
    }

    #[test]
    fn an_enum_variant_is_a_case_of_its_enum() {
        let src = "pub enum E { A, B(u32) }";
        let f = parse_rust("src/lib.rs", src);
        assert!(
            f.cases
                .iter()
                .any(|c| c.variant == "A" && c.enum_name == "E")
        );
        assert!(
            f.symbols
                .iter()
                .any(|s| s.kind == "variant" && s.path == "E::A")
        );
    }

    #[test]
    fn a_use_tree_is_flattened_to_module_paths() {
        let src = "use crate::foo::{bar, baz::Qux};";
        let f = parse_rust("src/lib.rs", src);
        let mods: Vec<&str> = f.imports.iter().map(|i| i.module.as_str()).collect();
        assert!(mods.contains(&"crate::foo::bar"), "{mods:?}");
        assert!(mods.contains(&"crate::foo::baz::Qux"), "{mods:?}");
    }

    #[test]
    fn a_method_call_records_the_receiver_method() {
        let src = "pub fn f(v: &Vec<u32>) { v.push(1); }";
        let f = parse_rust("src/lib.rs", src);
        assert!(f.calls.iter().any(|c| c.name == "push" && c.method));
    }

    #[test]
    fn a_file_that_does_not_parse_yields_its_hash_and_no_symbols() {
        let f = parse_rust("src/bad.rs", "fn ( {");
        assert!(f.symbols.is_empty());
        assert_eq!(f.sha256.len(), 64);
    }
}
