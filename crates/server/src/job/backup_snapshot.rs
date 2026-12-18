//! spec-47 (DEF-058): the consistent snapshot seam used by `amem job backup`.

use std::path::Path;

use agent_memory_core::store::table_digest::{TableDigester, TableDigests};

/// What the snapshot source reports about the file it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub items_rows: u64,
    pub total_rows: u64,
    pub dst_bytes: u64,
}

/// Seam: where a backup's `agent-memory.redb` comes from. Real: [`HttpSnapshotSource`] (service
/// export); tests: a local-file fake.
pub trait SnapshotSource: Send + Sync {
    /// `code = false`: export the main store to `dst`; `code = true`: export `code.redb`.
    fn snapshot(&self, dst: &Path, code: bool) -> Result<SnapshotInfo, String>;
}

/// Real source: `POST {url}/v1/store/export` — the running service copies the live redb under ONE
/// read transaction to `dst` (AMEM_EXPORT_DIR must allow it) and returns the snapshot's own counts.
/// spec-51: the code graph is its own file inside every generation.
pub const CODE_FILE: &str = "code.redb";

/// Export BOTH stores into `dest` and digest each file (main first, then code). Any error
/// bubbles up so the job refuses before writing a manifest.
pub fn export_both(
    snapshot: &dyn SnapshotSource,
    digester: &dyn TableDigester,
    dest: &Path,
) -> Result<(SnapshotInfo, TableDigests, TableDigests), String> {
    let main = dest.join("agent-memory.redb");
    let info = snapshot.snapshot(&main, false)?;
    let code = dest.join(CODE_FILE);
    snapshot.snapshot(&code, true)?;
    let main_digests = digester.digests(&main)?;
    let code_digests = digester.digests(&code)?;
    Ok((info, main_digests, code_digests))
}

pub struct HttpSnapshotSource {
    pub url: String,
    pub token: Option<String>,
}

impl SnapshotSource for HttpSnapshotSource {
    fn snapshot(&self, dst: &Path, code: bool) -> Result<SnapshotInfo, String> {
        let base = self.url.trim_end_matches('/').to_string();
        let dst_s = dst
            .to_str()
            .ok_or_else(|| format!("dst is not valid UTF-8: {}", dst.display()))?
            .to_string();
        let token = self.token.clone();
        let store = if code { "code" } else { "main" };
        let body = serde_json::json!({ "dst": dst_s, "store": store });
        // backup::run is async: step aside so the blocking call can drive its own request.
        tokio::task::block_in_place(|| {
            let rt = tokio::runtime::Handle::current();
            rt.block_on(async move {
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(1800))
                    .build()
                    .map_err(|e| format!("http client: {e}"))?;
                let mut req = client.post(format!("{base}/v1/store/export")).json(&body);
                if let Some(t) = token.as_deref() {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| format!("POST {base}/v1/store/export failed: {e}"))?;
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if !status.is_success() {
                    return Err(format!(
                        "service export refused ({status}): {}",
                        text.chars().take(300).collect::<String>()
                    ));
                }
                let v: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|e| format!("unreadable export response: {e}"))?;
                let items_rows = v
                    .get("items_rows")
                    .and_then(|x| x.as_u64())
                    .ok_or_else(|| format!("export response without items_rows: {text:.200}"))?;
                Ok(SnapshotInfo {
                    items_rows,
                    total_rows: v.get("total_rows").and_then(|x| x.as_u64()).unwrap_or(0),
                    dst_bytes: v.get("dst_bytes").and_then(|x| x.as_u64()).unwrap_or(0),
                })
            })
        })
    }
}
