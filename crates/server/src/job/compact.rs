//! `amem job compact` — explicit in-place compaction of the live store (DEF-054).
//!
//! Asks the running service (`POST /v1/store/compact`) because the service is the single writer;
//! the job never opens the store itself. Exit 0 compacted/checked · 1 busy or refused ·
//! 2 transport error or unreadable response.

use std::time::Duration;

use agent_memory_core::memory::CompactOutcome;

pub struct Args {
    pub url: String,
    pub token: Option<String>,
}

/// One line printed on success: `before_bytes=… after_bytes=… compacted=…`.
pub fn format_outcome(o: &CompactOutcome) -> String {
    format!(
        "before_bytes={} after_bytes={} compacted={}",
        o.before_bytes, o.after_bytes, o.compacted
    )
}

pub async fn run(args: Args) -> i32 {
    let url = format!("{}/v1/store/compact", args.url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut req = client.post(&url);
    if let Some(t) = args.token.as_deref() {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ERROR: POST {url} failed: {e}");
            return 2;
        }
    };
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        eprintln!("BUSY: POST {url} -> {status}: {text}");
        return 1;
    }
    match serde_json::from_str::<CompactOutcome>(&text) {
        Ok(outcome) => {
            println!("{}", format_outcome(&outcome));
            0
        }
        Err(e) => {
            eprintln!("ERROR: unreadable compact response: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_compact_prints_before_and_after() {
        let line = format_outcome(&CompactOutcome {
            before_bytes: 1_000,
            after_bytes: 400,
            compacted: true,
        });
        assert!(line.contains("before_bytes=1000"), "{line}");
        assert!(line.contains("after_bytes=400"), "{line}");
        assert!(line.contains("compacted=true"), "{line}");
    }
}
