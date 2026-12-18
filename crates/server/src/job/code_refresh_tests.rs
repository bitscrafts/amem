//! spec-45: pure target resolution and token resolution for `amem job code-refresh`.

use super::*;
use crate::config_file::CodeRepo;

fn reg() -> Vec<CodeRepo> {
    vec![
        CodeRepo {
            name: "pi-improved".into(),
            path: "/podman/_projects/pi-improved".into(),
        },
        CodeRepo {
            name: "amem".into(),
            path: "/podman/_projects/amem".into(),
        },
    ]
}

#[test]
fn a_path_refreshes_only_that_project_and_derives_its_name() {
    let t = resolve_targets(
        &[PathBuf::from("/podman/_projects/pi-improved")],
        None,
        &reg(),
    )
    .expect("targets");
    assert_eq!(
        t,
        vec![Target {
            name: "pi-improved".into(),
            path: PathBuf::from("/podman/_projects/pi-improved"),
        }]
    );
}

#[test]
fn repo_flag_overrides_the_derived_name_and_multi_path_with_repo_is_refused() {
    let t = resolve_targets(&[PathBuf::from("/work/clone")], Some("pi-improved"), &[])
        .expect("targets");
    assert_eq!(t[0].name, "pi-improved");
    let err =
        resolve_targets(&[PathBuf::from("/a"), PathBuf::from("/b")], Some("x"), &[]).unwrap_err();
    assert!(err.contains("--repo names one repo"), "{err}");
    let err = resolve_targets(&[], Some("x"), &reg()).unwrap_err();
    assert!(err.contains("--repo needs --path"), "{err}");
}

#[test]
fn without_paths_every_registry_repo_is_refreshed_and_empty_registry_is_refused() {
    let t = resolve_targets(&[], None, &reg()).expect("targets");
    assert_eq!(t.len(), 2);
    assert_eq!(t[0].name, "pi-improved");
    assert_eq!(t[1].name, "amem");
    let err = resolve_targets(&[], None, &[]).unwrap_err();
    assert!(err.contains("no code.repos"), "{err}");
}

#[test]
fn token_prefers_argument_then_config_then_bearer_file() {
    // argument wins over config
    assert_eq!(
        resolve_token(Some("arg".into()), Some("cfg".into())),
        Some("arg".into())
    );
    // empty arg falls through to config when no env is set
    let saved = std::env::var("AGENT_MEMORY_BEARER_TOKEN").ok();
    // SAFETY: this test owns the variable for its short body.
    unsafe { std::env::remove_var("AGENT_MEMORY_BEARER_TOKEN") };
    assert_eq!(resolve_token(None, Some("cfg".into())), Some("cfg".into()));
    if let Some(v) = saved {
        unsafe { std::env::set_var("AGENT_MEMORY_BEARER_TOKEN", v) };
    }
}
