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
