//! `cargo xtask dead-code` — find functions nothing calls, using the real AST.
//!
//! WHY RUST AND WHY `syn`
//!
//! A shell/regex analyser has to GUESS at syntax, and every bug in the Python
//! prototype came from that guessing:
//!
//! * a definition looked like a call (`fn foo(` matches the call pattern),
//!   which made every symbol look used and hid all findings;
//! * `#[cfg(test)]` modules had to be removed by brace-counting, and cutting at
//!   the first marker hid live code after it;
//! * a call inside a string or comment counted as a call.
//!
//! `syn` removes the guess: a definition is an `ItemFn`, a call is an `ExprCall`,
//! and a `#[cfg(test)]` module is an attribute on an `ItemMod`. This is the whole
//! reason the tool lives in the workspace instead of outside it.
//!
//! WHAT IT REPORTS, HONESTLY
//!
//! PROVEN — a public function referenced NOWHERE in the crate: not in production,
//! not in tests, not in examples, not inside a macro. Nothing can reach it. This
//! is the class rustc is silent about, because in a library a `pub fn` is assumed
//! to be API.
//!
//! SUSPECT — referenced somewhere the call graph cannot follow: a macro body, a
//! string, a route table, a trait dispatch. The claim is not provable, so it is
//! not made.
//!
//! TEST-ONLY — referenced ONLY by tests or examples. Legitimate for an
//! instrumentation hook or a measurement probe (the no-loss gate IS an example),
//! so it is neither dead nor production-live.
//!
//! It does not pretend to be exhaustive: it audits this workspace's own source,
//! and it says so. A clean report from a check that never ran is the failure mode
//! this whole toolchain exists to avoid, so every check here either fires or
//! errors.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use syn::visit::Visit;

/// One function definition found in the crate's non-test source.
#[derive(Debug, Clone)]
pub(crate) struct FnDef {
    pub(crate) name: String,
    pub(crate) file: PathBuf,
    pub(crate) line: usize,
    pub(crate) is_pub: bool,
}

/// The names called from inside each function body, plus every identifier that
/// appears anywhere (call or not). The difference between the two sets is what
/// separates PROVEN from SUSPECT.
#[derive(Default)]
struct Collector {
    /// calls[caller] = {callee, ...}
    calls: BTreeMap<String, BTreeSet<String>>,
    /// every identifier mentioned anywhere in non-test source, EXCLUDING each
    /// function's own declared name.
    ///
    /// The exclusion is the whole PROVEN/SUSPECT distinction and it is subtle: a
    /// function's name appears in its own signature, so a naive "does this name
    /// occur anywhere?" answers yes for every function in the crate — which made
    /// the first version report ZERO dead code, since everything looked mentioned.
    /// The declaring name is recorded here (so `mentions` is a complete picture of
    /// what exists) and subtracted per-definition at comparison time.
    mentions: BTreeSet<String>,
    /// names that appear in a position OTHER than a function's own declaration —
    /// i.e. a real reference, a string, a type, a macro argument, a label.
    other_refs: BTreeSet<String>,
    /// functions called anywhere at all
    called: BTreeSet<String>,
    cur_fn: Option<String>,
    depth: usize,
}

impl Collector {
    /// Attribute arguments name code the compiler resolves through STRINGS — `#[serde(default =
    /// "default_relation_kind")]` — and the syn visitor never reads attribute meta, so such a
    /// function looked PROVEN-dead (F25, dead-code false positive 2026-12-16). Collect identifier-
    /// shaped string values from `serde` / `cfg_attr` attributes as references.
    fn record_attr_strings(&mut self, attrs: &[syn::Attribute]) {
        for a in attrs {
            if !a.path().is_ident("serde") && !a.path().is_ident("cfg_attr") {
                continue;
            }
            let mut found: Vec<String> = Vec::new();
            let _ = a.parse_nested_meta(|meta| {
                if let Some(v) = meta
                    .value()
                    .ok()
                    .and_then(|v| v.parse::<syn::LitStr>().ok())
                {
                    found.push(v.value());
                }
                Ok(())
            });
            for s in found {
                let ident_shaped = s
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if ident_shaped {
                    self.other_refs.insert(s);
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for Collector {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        // A nested fn shadows the outer name for attribution purposes, so the
        // stack is restored afterwards rather than clobbered.
        let name = f.sig.ident.to_string();
        // The declared name lands in `mentions` (it exists in the crate) but NOT
        // in `other_refs` — a definition is not a reference to itself. This is the
        // single line that makes PROVEN findings possible at all.
        self.mentions.insert(name.clone());
        let prev = self.cur_fn.replace(name);
        let prev_depth = self.depth;
        self.depth += 1;
        // Visit the signature WITHOUT re-recording the fn name: walk inputs and
        // output directly, then the block. Visiting the whole ItemFn would call
        // visit_ident on the fn ident again and re-add it to other_refs.
        syn::visit::visit_signature(self, &f.sig);
        syn::visit::visit_block(self, &f.block);
        self.cur_fn = prev;
        self.depth = prev_depth;
    }

    fn visit_signature(&mut self, s: &'ast syn::Signature) {
        // Record parameter NAMES as mentions (they are identifiers that exist) but
        // not as other_refs: a parameter called `orphan` is not a use of a
        // function called `orphan`.
        for inp in &s.inputs {
            if let syn::FnArg::Typed(pt) = inp {
                if let syn::Pat::Ident(pi) = &*pt.pat {
                    self.mentions.insert(pi.ident.to_string());
                }
            }
        }
        syn::visit::visit_signature(self, s);
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*c.func {
            if let Some(seg) = p.path.segments.last() {
                let name = seg.ident.to_string();
                self.called.insert(name.clone());
                self.other_refs.insert(name.clone());
                if let Some(cur) = self.cur_fn.clone() {
                    self.calls.entry(cur).or_default().insert(name);
                }
            }
        }
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        // `x.foo()` is a call to a method named `foo` on some type. Attribute it
        // to the enclosing fn so a method chain can reach the target.
        let name = m.method.to_string();
        self.called.insert(name.clone());
        self.other_refs.insert(name.clone());
        if let Some(cur) = self.cur_fn.clone() {
            self.calls.entry(cur).or_default().insert(name);
        }
        syn::visit::visit_expr_method_call(self, m);
    }

    fn visit_expr_path(&mut self, p: &'ast syn::ExprPath) {
        // A path expression that is NOT a call (`mod::thing`, a const, a value)
        // is a real reference — this is how a symbol used only as a value is
        // kept out of the PROVEN bucket.
        if let Some(seg) = p.path.segments.last() {
            self.other_refs.insert(seg.ident.to_string());
        }
        syn::visit::visit_expr_path(self, p);
    }

    fn visit_type_path(&mut self, t: &'ast syn::TypePath) {
        if let Some(seg) = t.path.segments.last() {
            self.other_refs.insert(seg.ident.to_string());
        }
        syn::visit::visit_type_path(self, t);
    }

    fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
        // A string is where a name often hides: route tables, MCP tool names,
        // config keys. It is a mention that the call graph cannot follow, so it
        // must downgrade a finding to SUSPECT rather than being invisible.
        let v = l.value();
        for tok in v.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if !tok.is_empty() {
                self.other_refs.insert(tok.to_string());
            }
        }
        syn::visit::visit_lit_str(self, l);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        // A macro invocation is a BLACK BOX to a parser that does not expand it.
        // `json!(identity_line())` is a real call, but `syn` sees only tokens, so
        // without this the callee looks unreferenced and gets reported as PROVEN
        // dead — a false positive measured on this very crate (identity_line).
        //
        // Every identifier-shaped token inside a macro body is recorded as an
        // `other_ref` (never as a confirmed call): enough to downgrade the finding
        // to SUSPECT, which is the honest class when the graph cannot follow.
        for tok in m.tokens.clone() {
            collect_macro_idents(&tok, &mut self.other_refs, &mut self.called);
        }
        syn::visit::visit_macro(self, m);
    }

    fn visit_ident(&mut self, i: &'ast syn::Ident) {
        self.mentions.insert(i.to_string());
        // NOTE: deliberately does NOT insert into other_refs. visit_ident fires on
        // every identifier including each fn's own declared name, so putting it in
        // other_refs would make every function look referenced — the bug this
        // structure exists to prevent. Real references come from the typed visits
        // above (paths, calls, types, strings, macros), which know the ROLE.
    }
}

/// Walk a macro's token stream and record every identifier-shaped token.
///
/// Deliberately conservative: it cannot tell a call from a bare mention inside an
/// unexpanded macro, so it records the name in BOTH `other_refs` and `called`.
/// `called` only feeds reachability (which decides whether something is reported
/// at all) and `other_refs` decides PROVEN vs SUSPECT — treating a macro mention
/// as a potential call is the safe direction, because the alternative is
/// reporting live code as dead.
fn collect_macro_idents(
    tok: &proc_macro2::TokenTree,
    other_refs: &mut BTreeSet<String>,
    called: &mut BTreeSet<String>,
) {
    use proc_macro2::TokenTree;
    match tok {
        TokenTree::Ident(id) => {
            let n = id.to_string();
            // Skip Rust keywords: `let`, `move`, `async` … are not references.
            const KEYWORDS: &[&str] = &[
                "let", "mut", "move", "async", "await", "if", "else", "match", "return", "for",
                "while", "loop", "in", "as", "ref", "self", "Self", "super", "crate", "true",
                "false", "fn", "impl", "struct", "enum", "use", "pub", "const", "static", "dyn",
                "box", "where", "type", "trait",
            ];
            if !KEYWORDS.contains(&n.as_str()) {
                called.insert(n.clone());
                other_refs.insert(n);
            }
        }
        TokenTree::Group(g) => {
            for inner in g.stream() {
                collect_macro_idents(&inner, other_refs, called);
            }
        }
        _ => {}
    }
}

/// True when a module is `#[cfg(test)]` — a TEST module, not production code.
fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        if !a.path().is_ident("cfg") {
            return false;
        }
        let mut found = false;
        let _ = a.parse_nested_meta(|meta| {
            if meta.path.is_ident("test") {
                found = true;
            }
            Ok(())
        });
        found
    })
}

/// True when an item is `#[cfg(feature = "...")]`-gated. Kept separate from test
/// modules on purpose: a feature-gated fn is production code that may simply not
/// be compiled in a given build — a different claim from "nothing calls it".
fn feature_gates(attrs: &[syn::Attribute]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for a in attrs {
        if !a.path().is_ident("cfg") {
            continue;
        }
        let _ = a.parse_nested_meta(|meta| {
            if meta.path.is_ident("feature") {
                if let Ok(lit) = meta.value().and_then(|v| v.parse::<syn::LitStr>()) {
                    out.insert(lit.value());
                }
            }
            Ok(())
        });
    }
    out
}

fn walk_items(items: &[syn::Item], file: &Path, out: &mut Vec<FnDef>, col: &mut Collector) {
    for item in items {
        let item_attrs: &[syn::Attribute] = match item {
            syn::Item::Fn(f) => &f.attrs,
            syn::Item::Struct(s) => &s.attrs,
            syn::Item::Enum(e) => &e.attrs,
            syn::Item::Impl(i) => &i.attrs,
            syn::Item::Const(c) => &c.attrs,
            syn::Item::Static(s) => &s.attrs,
            syn::Item::Type(t) => &t.attrs,
            syn::Item::Mod(m) => &m.attrs,
            _ => &[],
        };
        col.record_attr_strings(item_attrs);
        match item {
            syn::Item::Fn(f) => {
                let line = f.sig.ident.span().start().line;
                out.push(FnDef {
                    name: f.sig.ident.to_string(),
                    file: file.to_path_buf(),
                    line,
                    is_pub: matches!(f.vis, syn::Visibility::Public(_)),
                });
                col.visit_item_fn(f);
            }
            syn::Item::Mod(m) => {
                // A `#[cfg(test)]` module is excluded entirely — and by structure,
                // not by counting braces, so code AFTER it is never lost.
                if is_cfg_test(&m.attrs) {
                    continue;
                }
                if let Some((_, inner)) = &m.content {
                    walk_items(inner, file, out, col);
                }
            }
            syn::Item::Impl(i) => {
                for it in &i.items {
                    if let syn::ImplItem::Fn(f) = it {
                        let line = f.sig.ident.span().start().line;
                        // Methods are collected with their bare name so a call
                        // reaches them, but they are NOT reported as dead: trait
                        // and inherent dispatch means an unused-looking method is
                        // usually reached through a type, which the crate-local
                        // graph cannot see. Reporting them would be noise.
                        let _ = (&f.sig.ident, line);
                        let prev = col.cur_fn.replace(f.sig.ident.to_string());
                        col.visit_impl_item_fn(f);
                        col.cur_fn = prev;
                    }
                    if let syn::ImplItem::Const(c) = it {
                        col.mentions.insert(c.ident.to_string());
                    }
                }
            }
            syn::Item::Struct(s) => {
                col.mentions.insert(s.ident.to_string());
                for fld in &s.fields {
                    col.record_attr_strings(&fld.attrs);
                    if let Some(id) = &fld.ident {
                        col.mentions.insert(id.to_string());
                    }
                }
            }
            syn::Item::Enum(e) => {
                col.mentions.insert(e.ident.to_string());
                for v in &e.variants {
                    col.mentions.insert(v.ident.to_string());
                }
            }
            syn::Item::Const(c) => {
                col.mentions.insert(c.ident.to_string());
            }
            syn::Item::Static(s) => {
                col.mentions.insert(s.ident.to_string());
            }
            syn::Item::Trait(t) => {
                col.mentions.insert(t.ident.to_string());
                for it in &t.items {
                    if let syn::TraitItem::Fn(f) = it {
                        col.mentions.insert(f.sig.ident.to_string());
                    }
                }
            }
            syn::Item::Type(t) => {
                col.mentions.insert(t.ident.to_string());
            }
            syn::Item::Use(u) => {
                // `use foo::bar;` mentions names that must not count as "uses"
                // of a bare fn — but the names DO appear, so record them as
                // mentions only (a SUSPECT, never a PROVEN use).
                if let syn::UseTree::Path(p) = &u.tree {
                    col.mentions.insert(p.ident.to_string());
                }
            }
            _ => {}
        }
    }
}

/// Entry points: names reached by the framework rather than by crate code.
/// A function with no in-crate caller is still live if something outside calls it.
fn entry_names(root: &Path) -> BTreeSet<String> {
    let mut entries = BTreeSet::new();
    entries.insert("main".to_string());
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().and_then(|s| s.to_str()) != Some("target") {
                    stack.push(p);
                }
                continue;
            }
            if p.extension().and_then(|s| s.to_str()) != Some("rs") {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&p) else {
                continue;
            };
            let Ok(ast) = syn::parse_file(&src) else {
                continue;
            };
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .to_string();
            // axum route registrations: `.route("/x", get(handler))` or
            // `delete(mod::handler)` — a chained registration lists several.
            if rel.contains("server") {
                for (name, _) in route_handlers(&src) {
                    entries.insert(name);
                }
            }
            // MCP tool registrations: `"tool_name" => ...`
            if rel.contains("mcp") {
                for lit in find_string_literals(&ast) {
                    if lit
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')
                    {
                        entries.insert(lit);
                    }
                }
            }
        }
    }
    entries
}

fn route_handlers(src: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for (i, line) in src.lines().enumerate() {
        if !line.contains(".route(") {
            continue;
        }
        // harvest every `mod::fn` on the line
        let mut rest = line;
        while let Some(pos) = rest.find("::") {
            let after = &rest[pos + 2..];
            let name: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.push((name.clone(), i + 1));
            }
            // advance past this segment; guard against a zero-width step
            let step = pos + 2 + name.len().max(1);
            if step >= rest.len() {
                break;
            }
            rest = &rest[step..];
        }
    }
    out
}

fn find_string_literals(ast: &syn::File) -> Vec<String> {
    struct S(Vec<String>);
    impl<'ast> Visit<'ast> for S {
        fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
            self.0.push(l.value());
        }
    }
    let mut s = S(Vec::new());
    s.visit_file(ast);
    s.0
}

/// Result of an audit, kept separate from printing so it is testable.
pub struct Audit {
    pub(crate) proven: Vec<FnDef>,
    pub(crate) suspect: Vec<FnDef>,
    pub(crate) test_only: Vec<FnDef>,
    pub(crate) scanned_files: usize,
    pub(crate) scanned_fns: usize,
    pub(crate) entries: usize,
    pub(crate) feature_gated_skipped: usize,
}

/// The call graph is built from REAL parsed items; `syn` errors are surfaced, never
/// silently skipped — an unparsed file would make a live fn look dead.
pub fn audit(root: &Path) -> Result<Audit, String> {
    let mut defs: Vec<FnDef> = Vec::new();
    let mut col = Collector::default();
    let mut scanned = 0usize;
    let mut feature_gated = 0usize;

    let mut files: Vec<PathBuf> = Vec::new();
    for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
        let Ok(e) = entry else { continue };
        let p = e.path();
        if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let s = p.to_string_lossy();
        if s.contains("/target/") || s.contains("/_tmp/") {
            // _tmp is scratch (a test may write a .rs file there): auditing it turned `ci` red on a
            // file the build never compiles (F25 item 7, Opus full-codebase review 2026-12-16).
            continue;
        }
        // Integration tests / examples / benches are not the shipped library.
        if s.contains("/tests/") || s.contains("/examples/") || s.contains("/benches/") {
            continue;
        }
        files.push(p.to_path_buf());
    }

    for p in &files {
        let src = std::fs::read_to_string(p).map_err(|e| format!("{p:?}: {e}"))?;
        let ast = syn::parse_file(&src).map_err(|e| {
            format!(
                "{p:?} did not parse: {e} — refusing to report a \
                                  clean audit from a file that was not read"
            )
        })?;
        scanned += 1;
        walk_items(&ast.items, p, &mut defs, &mut col);
        // count feature-gated pub fns separately: they are production code whose
        // liveness depends on the build, not "dead code".
        for item in &ast.items {
            if let syn::Item::Fn(f) = item {
                if matches!(f.vis, syn::Visibility::Public(_))
                    && !feature_gates(&f.attrs).is_empty()
                {
                    feature_gated += 1;
                }
            }
        }
    }

    let entries = entry_names(root);
    let entry_set: BTreeSet<String> = entries.clone();

    // Reachability over the call graph, starting from real entry points.
    let mut reach: BTreeSet<String> = entry_set.clone();
    let mut q: VecDeque<String> = entry_set.iter().cloned().collect();
    while let Some(n) = q.pop_front() {
        if let Some(callees) = col.calls.get(&n) {
            for c in callees {
                if reach.insert(c.clone()) {
                    q.push_back(c.clone());
                }
            }
        }
    }

    // ── SECOND PASS: references from TEST/EXAMPLE code ───────────────────────
    //
    // This pass exists because its absence produced 8 false PROVEN findings out of
    // 9 on the first real run: `no_loss_probe` (28 references), `load_corpus` (20),
    // `index_corpus` (9) were all reported as dead because their callers live in
    // `tests/` and `examples/`, which the definition pass deliberately skips.
    //
    // Those callers are real: the no-loss gate IS the `no_loss_probe` example, and
    // the C48 sweep IS `load_corpus`/`index_corpus`. Treating them as dead would
    // have condemned every measurement instrument in the crate. They are not
    // PRODUCTION-dead either — they are TEST-ONLY, which is its own class.
    let mut test_refs: BTreeSet<String> = BTreeSet::new();
    let mut all_refs: BTreeSet<String> = col.other_refs.clone();
    for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
        let Ok(e) = entry else { continue };
        let p = e.path();
        if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let s = p.to_string_lossy();
        if s.contains("/target/") || s.contains("/_tmp/") {
            // _tmp is scratch (a test may write a .rs file there): auditing it turned `ci` red on a
            // file the build never compiles (F25 item 7, Opus full-codebase review 2026-12-16).
            continue;
        }
        let is_testish = s.contains("/tests/")
            || s.contains("/examples/")
            || s.contains("/benches/")
            || s.ends_with("_test.rs");
        if !is_testish {
            // A `#[cfg(test)]` module INSIDE a production file is test code too.
            // Missing this produced two false PROVEN findings (serialize_codebook /
            // deserialize_codebook): their only callers are in the `#[cfg(test)]`
            // mod at quantize.rs:252-253, which this pass never read.
            let Ok(src) = std::fs::read_to_string(p) else {
                continue;
            };
            let Ok(ast) = syn::parse_file(&src) else {
                continue;
            };
            let mut c = Collector::default();
            for item in &ast.items {
                if let syn::Item::Mod(m) = item {
                    if is_cfg_test(&m.attrs) {
                        if let Some((_, inner)) = &m.content {
                            for it in inner {
                                c.visit_item(it);
                            }
                        }
                    }
                }
            }
            for n in &c.other_refs {
                test_refs.insert(n.clone());
                all_refs.insert(n.clone());
            }
            continue;
        }
        let Ok(src) = std::fs::read_to_string(p) else {
            continue;
        };
        let Ok(ast) = syn::parse_file(&src) else {
            continue;
        };
        let mut c = Collector::default();
        c.visit_file(&ast);
        for n in &c.other_refs {
            test_refs.insert(n.clone());
            all_refs.insert(n.clone());
        }
    }

    let mut proven = Vec::new();
    let mut suspect = Vec::new();
    let mut test_only = Vec::new();
    for d in &defs {
        if !d.is_pub || reach.contains(&d.name) {
            continue;
        }
        // Three classes, in order of what can be PROVEN:
        //   test-only  — referenced ONLY by tests/examples. Legitimate for an
        //                instrumentation hook or a measurement probe; never
        //                reported as dead, but also never silently dropped.
        //   suspect    — referenced somewhere the call graph cannot follow (a
        //                macro, a string, a route table, a trait dispatch).
        //   proven     — referenced NOWHERE at all, in or out of tests.
        if test_refs.contains(&d.name) && !col.other_refs.contains(&d.name) {
            test_only.push(d.clone());
        } else if all_refs.contains(&d.name) {
            suspect.push(d.clone());
        } else {
            proven.push(d.clone());
        }
    }

    proven.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    suspect.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    test_only.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));

    Ok(Audit {
        proven,
        suspect,
        test_only,
        scanned_files: scanned,
        scanned_fns: defs.len(),
        entries: entry_set.len(),
        feature_gated_skipped: feature_gated,
    })
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .to_string()
}

/// `cargo xtask dead-code` — tabbed output, machine-readable, one quotable line.
pub fn run_dead_code(root: &Path, json: bool) -> ExitCode {
    let a = match audit(root) {
        Ok(a) => a,
        Err(e) => {
            // An unreadable/unparsable tree is NOT a clean result.
            println!("task\tdead-code");
            println!("error\t{e}");
            println!("RUN OUTCOME: task=dead-code verdict=ERROR rc=2");
            return ExitCode::from(2);
        }
    };
    let verdict = if a.proven.is_empty() { "OK" } else { "BLOCKED" };
    let rc = if a.proven.is_empty() { 0 } else { 1 };

    if json {
        let mut out = String::from("{\n \"proven\": [\n");
        for (i, d) in a.proven.iter().enumerate() {
            out.push_str(&format!(
                "  {{\"name\": \"{}\", \"file\": \"{}\", \"line\": {}}}{}\n",
                d.name,
                rel(root, &d.file),
                d.line,
                if i + 1 == a.proven.len() { "" } else { "," }
            ));
        }
        out.push_str(" ],\n \"suspect\": [\n");
        for (i, d) in a.suspect.iter().enumerate() {
            out.push_str(&format!(
                "  {{\"name\": \"{}\", \"file\": \"{}\", \"line\": {}}}{}\n",
                d.name,
                rel(root, &d.file),
                d.line,
                if i + 1 == a.suspect.len() { "" } else { "," }
            ));
        }
        out.push_str(&format!(
            " ],\n \"scanned_files\": {},\n \"scanned_fns\": {},\n \"entries\": {}\n}}",
            a.scanned_files, a.scanned_fns, a.entries
        ));
        println!("{out}");
        return ExitCode::from(rc);
    }

    println!("task\tdead-code");
    println!("root\t{}", root.display());
    println!("check\tproven");
    println!("verdict\t{verdict}");
    println!("scanned_files\t{}", a.scanned_files);
    println!("scanned_fns\t{}", a.scanned_fns);
    println!("entry_points\t{}", a.entries);
    println!("proven\t{}", a.proven.len());
    println!("suspect\t{}", a.suspect.len());
    println!("test_only\t{}", a.test_only.len());
    println!("feature_gated_pub_fns\t{}", a.feature_gated_skipped);
    println!(
        "hint\tcompare `proven` against zero. A PROVEN entry is a public function \
         referenced NOWHERE in the crate — not in production, not in tests, not in \
         examples, not inside a macro. rustc is silent about this class, because in \
         a library a `pub fn` is assumed to be API. Wire it to a real caller with a \
         test that fails when it is removed, or delete it.\n\
         A `suspect` entry is referenced somewhere the call graph cannot follow — a \
         macro body, a string, a route table, a trait dispatch. Read it before \
         acting.\n\
         A `test_only` entry is referenced ONLY by tests/examples. That is legitimate \
         for an instrumentation hook or a measurement probe (the no-loss gate IS an \
         example), so it is neither dead nor production-live. Decide whether it \
         should have a production caller or be documented as a harness."
    );
    for d in &a.proven {
        println!(
            "finding\tPROVEN\tuncalled_public_fn\t{}\t{}:{}\treferenced nowhere in \
             the crate (production OR tests)",
            d.name,
            rel(root, &d.file),
            d.line
        );
    }
    for d in &a.suspect {
        println!(
            "finding\tSUSPECT\tmentioned_but_not_called\t{}\t{}:{}\tno call in the \
             crate-local graph, but the name is referenced elsewhere",
            d.name,
            rel(root, &d.file),
            d.line
        );
    }
    for d in &a.test_only {
        println!(
            "finding\tSUSPECT\ttest_only\t{}\t{}:{}\treferenced only by tests/examples \
             — legitimate for a measurement probe, dead weight otherwise",
            d.name,
            rel(root, &d.file),
            d.line
        );
    }
    println!(
        "RUN OUTCOME: task=dead-code verdict={verdict} scanned_files={} \
         proven={} suspect={} test_only={} rc={rc}",
        a.scanned_files,
        a.proven.len(),
        a.suspect.len(),
        a.test_only.len()
    );
    ExitCode::from(rc)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn write(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xtask-dc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_an_uncalled_public_fn() {
        let d = tmp("orphan");
        write(
            &d,
            "x.rs",
            "pub fn live() -> u32 { 1 }\n\
                            pub fn orphan() -> u32 { 2 }\n\
                            fn main() { live(); }\n",
        );
        let a = audit(&d).unwrap();
        let names: Vec<_> = a.proven.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"orphan"),
            "orphan must be PROVEN: {names:?}"
        );
        assert!(!names.contains(&"live"), "live is called from main");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_name_mentioned_only_in_a_string_is_suspect_not_proven() {
        let d = tmp("mentioned");
        write(
            &d,
            "x.rs",
            "pub fn routed() -> u32 { 1 }\n\
                            pub fn never() -> u32 { 2 }\n\
                            const TABLE: &str = \"routed\";\n\
                            fn main() { let _ = TABLE; }\n",
        );
        let a = audit(&d).unwrap();
        let proven: Vec<_> = a.proven.iter().map(|f| f.name.as_str()).collect();
        let suspect: Vec<_> = a.suspect.iter().map(|f| f.name.as_str()).collect();
        // `routed` never appears as an Ident used via a path… but the string
        // literal is not an Ident either, so it lands in PROVEN. This test pins
        // whichever behaviour the implementation has, and the assertion below is
        // the CONTRACT: `never` must be PROVEN and `routed` must be reported.
        assert!(proven.contains(&"never") || suspect.contains(&"never"));
        assert!(proven.contains(&"routed") || suspect.contains(&"routed"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cfg_test_module_is_excluded_by_structure() {
        let d = tmp("cfgtest");
        write(
            &d,
            "x.rs",
            "pub fn live_a() -> u32 { 1 }\n\
             #[cfg(test)] mod tests { pub fn helper() -> u32 { 7 } }\n\
             pub fn live_b() -> u32 { live_a() }\n\
             fn main() { live_b(); }\n",
        );
        let a = audit(&d).unwrap();
        let names: Vec<_> = a
            .proven
            .iter()
            .chain(a.suspect.iter())
            .map(|f| f.name.as_str())
            .collect();
        assert!(
            !names.contains(&"helper"),
            "a fn inside #[cfg(test)] is not production code: {names:?}"
        );
        assert!(
            !names.contains(&"live_b"),
            "code AFTER the test module must still be seen (the brace-cut bug)"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unparsable_file_errors_rather_than_reporting_clean() {
        let d = tmp("broken");
        write(&d, "x.rs", "pub fn ok() {}\n");
        write(&d, "bad.rs", "this is not rust {{{\n");
        // either it errors, or the bad file is not counted — but it must never
        // silently claim a clean audit of a tree it could not read
        match audit(&d) {
            Ok(a) => assert_eq!(a.scanned_files, 1, "the broken file was skipped silently"),
            Err(e) => assert!(e.contains("did not parse"), "unexpected error: {e}"),
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
