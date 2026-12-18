async fn verify_generation(
    root: &Path,
    generation: &str,
    spare_port: u16,
    url: &str,
    token: Option<&str>,
    log: &Option<PathBuf>,
    deps: &Deps<'_>,
) -> i32 {
    let dest = root.join(generation);
    if !dest.is_dir() {
        log_to(log, &format!("ERROR: generation not found: {generation}"));
        return 3;
    }
    let scratch = match make_scratch() {
        Ok(d) => ScratchGuard(d),
        Err(e) => {
            log_to(log, &format!("ERROR: mktemp failed: {e}"));
            return 3;
        }
    };
    let dir = &scratch.0;
    if std::fs::copy(
        dest.join("agent-memory.redb"),
        dir.join("agent-memory.redb"),
    )
    .is_err()
    {
        log_to(log, "ERROR: restore copy failed");
        return 3;
    }
    if dest.join("fulltext").is_dir() {
        let _ = copy_dir(&dest.join("fulltext"), &dir.join("fulltext"));
    }
    // spec-51: restore code.redb alongside so the probe binary opens the split layout.
    if dest.join(crate::job::backup_snapshot::CODE_FILE).is_file() {
        let _ = std::fs::copy(
            dest.join(crate::job::backup_snapshot::CODE_FILE),
            dir.join(crate::job::backup_snapshot::CODE_FILE),
        );
    }
    let bin = env_str2("AMEM_BIN")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    let Some(bin) = bin else {
        log_to(log, "ERROR: binary not found/executable");
        return 3;
    };
    let serve_log = match std::fs::File::create(dir.join("serve.log")) {
        Ok(f) => f,
        Err(e) => {
            log_to(log, &format!("ERROR: cannot create serve.log: {e}"));
            return 3;
        }
    };
    let child = Command::new(&bin)
        .arg("--data-dir")
        .arg(dir)
        .arg("--bind-addr")
        .arg("127.0.0.1")
        .arg("--bind-port")
        .arg(spare_port.to_string())
        .env_remove("AMEM_CONFIG")
        .env_remove("AGENT_MEMORY_BEARER_TOKEN")
        .stdin(Stdio::null())
        .stdout(
            std::fs::OpenOptions::new()
                .append(true)
                .open(dir.join("serve.log"))
                .map(Stdio::from)
                .unwrap_or_else(|_| Stdio::null()),
        )
        .stderr(Stdio::from(serve_log))
        .spawn();
    let mut child: Child = match child {
        Ok(c) => c,
        Err(e) => {
            log_to(log, &format!("ERROR: cannot start restore probe: {e}"));
            return 3;
        }
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut code = 0u16;
    for _ in 0..30 {
        if let Ok(r) = client
            .get(format!("http://127.0.0.1:{spare_port}/v1/health"))
            .send()
            .await
        {
            code = r.status().as_u16();
            if code == 200 {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    if code != 200 {
        let _ = child.kill();
        let _ = child.wait();
        log_to(
            log,
            &format!(
                "VERIFY FAILED: restored store did not serve (health={code}) for {generation}"
            ),
        );
        return 3;
    }
    let got = match client
        .get(format!("http://127.0.0.1:{spare_port}/v1/health"))
        .send()
        .await
    {
        Ok(r) => match r.json::<serde_json::Value>().await {
            Ok(v) => v
                .pointer("/store/live_items")
                .map(|x| x.to_string())
                .unwrap_or_else(|| "unknown".into()),
            Err(_) => "unknown".into(),
        },
        Err(_) => "unknown".into(),
    };
    let _ = child.kill();
    let _ = child.wait();
    let want = manifest_value(&dest.join("MANIFEST.sha256"), "live_items")
        .unwrap_or_else(|| "unknown".into());
    if want != "unknown" && got != "unknown" && got != want {
        log_to(
            log,
            &format!("VERIFY FAILED: restored live_items={got} but manifest says {want}"),
        );
        return 3;
    }
    // spec-41: every table recorded in the manifest must match the restored file.
    let manifest_text =
        std::fs::read_to_string(dest.join("MANIFEST.sha256")).unwrap_or_default();
    let computed = match deps.digester.digests(&dir.join("agent-memory.redb")) {
        Ok(d) => d,
        Err(e) => {
            log_to(log, &format!("VERIFY FAILED: restored digests unreadable: {e}"));
            return 3;
        }
    };
    let matched = match crate::job::backup_io::compare_digests(&manifest_text, &computed) {
        Ok(n) => n,
        Err(e) => {
            log_to(log, &format!("VERIFY FAILED: {e}"));
            return 3;
        }
    };
    let code_matched = if manifest_text.contains("code_digest.") {
        let code_computed = match deps.digester.digests(&dir.join(crate::job::backup_snapshot::CODE_FILE)) {
            Ok(d) => d,
            Err(e) => {
                log_to(log, &format!("VERIFY FAILED: restored code digests unreadable: {e}"));
                return 3;
            }
        };
        match crate::job::backup_io::compare_code_digests(&manifest_text, &code_computed) {
            Ok(n) => n,
            Err(e) => {
                log_to(log, &format!("VERIFY FAILED (code.redb): {e}"));
                return 3;
            }
        }
    } else {
        0
    };
    log_to(
        log,
        &format!(
            "verify ok: {generation} restored and served (live_items={got}, manifest={want}, table_digests_matched={matched}, code_table_digests_matched={code_matched})"
        ),
    );
    let _ = (url, token);
    0
}

struct ScratchGuard(PathBuf);

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Scratch directory under the system temp dir for the restore verification.
fn make_scratch() -> std::io::Result<PathBuf> {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = base.join(format!(
        "amem-restore-verify.{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

