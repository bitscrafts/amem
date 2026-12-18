//! Dispatch for `amem job <action>` (extracted from main.rs so the entry point stays small).

use super::JobAction;

/// Run one job action and return its exit code.
pub async fn run(action: JobAction) -> i32 {
    match action {
        JobAction::Backup {
            data_dir,
            backup_root,
            list,
            verify,
            verify_only,
            url,
            token,
        } => {
            crate::job::backup::run(crate::job::backup::Args {
                data_dir: data_dir.clone(),
                backup_root: backup_root.clone(),
                list,
                verify,
                verify_only: verify_only.clone(),
                url: url.clone(),
                token: token.clone(),
            })
            .await
        }
        JobAction::NoLossGate {
            data_dir,
            state_dir,
        } => {
            crate::job::no_loss_gate::run(crate::job::no_loss_gate::Args {
                data_dir: data_dir.clone(),
                state_dir: state_dir.clone(),
            })
            .await
        }
        JobAction::ConsolidateHealth {
            state_dir,
            baseline,
        } => crate::job::consolidate_health::run(crate::job::consolidate_health::Args {
            state_dir: state_dir.clone(),
            baseline,
        }),
        JobAction::Canary { url, token, topic } => {
            crate::job::canary::run(crate::job::canary::Args {
                url: url.clone(),
                token: token.clone(),
                topic: topic.clone(),
            })
            .await
        }
        JobAction::Compact { url, token } => {
            crate::job::compact::run(crate::job::compact::Args {
                url: url.clone(),
                token: token.clone(),
            })
            .await
        }
        JobAction::Consolidate {
            url,
            token,
            state_dir,
        } => {
            crate::job::consolidate::run(crate::job::consolidate::Args {
                url: url.clone(),
                token: token.clone(),
                state_dir: state_dir.clone(),
            })
            .await
        }

        #[cfg(feature = "code-index")]
        JobAction::CodeRefresh {
            url,
            token,
            paths,
            repo,
            config,
            state_dir,
        } => {
            crate::job::code_refresh::run(crate::job::code_refresh::Args {
                url: url.clone(),
                token: token.clone(),
                paths: paths.clone(),
                repo: repo.clone(),
                config: config.clone(),
                state_dir: state_dir.clone(),
            })
            .await
        }
    }
}
