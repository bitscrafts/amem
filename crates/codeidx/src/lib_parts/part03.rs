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
        // never visited, so demo-repo's callers of `is_cross_device` had a caller the amem graph did not know.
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
            "crates/demo-repo/src/post.rs",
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
            "crates/demo-repo/src/loopstep.rs",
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

    fn write(path: &std::path::Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn walk_gitignore_is_respected_and_a_sibling_dir_is_still_indexed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write(&root.join(".gitignore"), "_repos/\nscratch/\n");
        write(&root.join("_repos/clone/src/lib.rs"), "pub fn third() {}");
        write(&root.join("scratch/bench.rs"), "fn bench() {}");
        write(&root.join("crates/app/src/lib.rs"), "pub fn own() {}");
        // near-miss: a name that only resembles an ignored one must still be indexed
        write(&root.join("crates/_repositories/src/lib.rs"), "pub fn kept() {}");
        let files = walk_rust_with(root, &WalkOptions::default()).unwrap();
        assert!(files.contains(&"crates/app/src/lib.rs".to_string()), "{files:?}");
        assert!(
            files.contains(&"crates/_repositories/src/lib.rs".to_string()),
            "{files:?}"
        );
        assert!(!files.iter().any(|f| f.starts_with("_repos/")), "{files:?}");
        assert!(!files.iter().any(|f| f.starts_with("scratch/")), "{files:?}");
        // control: with gitignore off the raw walk sees _repos (proves the rule came from .gitignore)
        let raw = walk_rust_with(
            root,
            &WalkOptions {
                respect_gitignore: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(raw.iter().any(|f| f.starts_with("_repos/")), "{raw:?}");
    }

    #[test]
    fn walk_exclude_flag_skips_the_named_directory_and_keeps_a_sibling() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        // no .gitignore at all: the rule under test is --exclude only
        write(&root.join("_repos/clone/src/lib.rs"), "pub fn third() {}");
        write(&root.join("crates/app/src/lib.rs"), "pub fn own() {}");
        write(&root.join("benchmarks/b.rs"), "fn b() {}");
        let files = walk_rust_with(
            root,
            &WalkOptions {
                excludes: vec!["_repos".to_string(), "benchmarks/".to_string()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(files, vec!["crates/app/src/lib.rs".to_string()], "{files:?}");
        // near-miss: a directory whose name merely contains the exclude stays indexed
        write(&root.join("crates/_repos_extra/src/lib.rs"), "pub fn x() {}");
        let files = walk_rust_with(
            root,
            &WalkOptions {
                excludes: vec!["_repos".to_string(), "benchmarks".to_string()],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(files.contains(&"crates/_repos_extra/src/lib.rs".to_string()), "{files:?}");
    }

    #[test]
    fn walk_plain_repo_without_gitignore_still_walks_its_dirs() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write(&root.join("src/lib.rs"), "pub fn a() {}");
        write(&root.join("xtask/src/main.rs"), "fn main() {}");
        write(&root.join("target/debug/gen.rs"), "fn t() {}");
        let files = walk_rust(root).unwrap();
        assert_eq!(
            files,
            vec!["src/lib.rs".to_string(), "xtask/src/main.rs".to_string()],
            "{files:?}"
        );
    }
}
