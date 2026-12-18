//! Backup I/O seams (spec-41, DEF-058): sparse-aware copying, free-space guard and per-table
//! digest manifest helpers. Traits are the seam (real implementations below, fakes in tests):
//! [`FileCopier`], [`SpaceProbe`]; the guard and manifest codecs are pure functions.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use agent_memory_core::store::table_digest::{TableDigest, TableDigests};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyReport {
    pub apparent_bytes: u64,
    pub written_bytes: u64,
}

/// Copies one file; `StdSparseCopier` keeps all-zero chunks as holes instead of writing them.
pub trait FileCopier {
    fn copy_sparse(&self, src: &Path, dst: &Path) -> std::io::Result<CopyReport>;
}

pub struct StdSparseCopier {
    pub chunk: usize,
}

impl Default for StdSparseCopier {
    fn default() -> Self {
        Self { chunk: 1024 * 1024 }
    }
}

impl FileCopier for StdSparseCopier {
    fn copy_sparse(&self, src: &Path, dst: &Path) -> std::io::Result<CopyReport> {
        let chunk = self.chunk.max(1);
        let mut input = std::fs::File::open(src)?;
        let mut output = std::fs::File::create(dst)?;
        let mut buf = vec![0u8; chunk];
        let mut apparent = 0u64;
        let mut written = 0u64;
        loop {
            let mut filled = 0usize;
            while filled < chunk {
                let n = input.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            let slice = &buf[..filled];
            if slice.iter().all(|&b| b == 0) {
                output.seek(SeekFrom::Current(filled as i64))?;
            } else {
                output.write_all(slice)?;
                written += filled as u64;
            }
            apparent += filled as u64;
        }
        output.set_len(apparent)?;
        output.flush()?;
        Ok(CopyReport {
            apparent_bytes: apparent,
            written_bytes: written,
        })
    }
}

/// Free/total bytes of the filesystem holding a directory.
pub trait SpaceProbe {
    fn free_and_total(&self, dir: &Path) -> std::io::Result<(u64, u64)>;
}

pub struct UnixStatvfsProbe;

impl SpaceProbe for UnixStatvfsProbe {
    fn free_and_total(&self, dir: &Path) -> std::io::Result<(u64, u64)> {
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let c = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "nul in path")
            })?;
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            // SAFETY: c is a valid NUL-terminated path and st is a writable statvfs buffer.
            let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let frsize = st.f_frsize as u64;
            Ok((st.f_bavail as u64 * frsize, st.f_blocks as u64 * frsize))
        }
        #[cfg(not(unix))]
        {
            let _ = dir;
            Ok((0, 0))
        }
    }
}

/// Allocated bytes of a file (blocks x 512 on Unix), 0 when it cannot be stat'ed.
pub fn allocated_bytes(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path)
            .map(|m| m.blocks() * 512)
            .unwrap_or(0)
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }
}

/// Pure free-space rule: required reserve = max(3 x allocated, 10 % of the volume); the copy is
/// allowed when `free_before - allocated >= required`. Returns the required reserve or a reason.
pub fn space_guard(free_before: u64, total: u64, allocated: u64) -> Result<u64, String> {
    let required = (allocated.saturating_mul(3)).max(total / 10);
    let free_after = free_before.saturating_sub(allocated);
    if free_after < required {
        return Err(format!(
            "REFUSE: backup needs free space: free_before={free_before} allocated={allocated} free_after={free_after} required_reserve={required} (max(3x allocated, 10% of {total}))"
        ));
    }
    Ok(required)
}

/// Convenience seam used by both backup and no-loss gate: probe `dir` with the real statvfs
/// probe and apply [`space_guard`] to the allocated bytes of `store`.
pub fn guard_dir(dir: &Path, store: &Path) -> Result<u64, String> {
    let allocated = allocated_bytes(store);
    let (free, total) = UnixStatvfsProbe
        .free_and_total(dir)
        .map_err(|e| format!("cannot read free space for {}: {e}", dir.display()))?;
    space_guard(free, total, allocated)
}

/// Manifest lines `digest.<table>=<rows>:<sha256>`, one per table in name order.
pub fn digest_lines(digests: &TableDigests) -> Vec<String> {
    digests
        .iter()
        .map(|(name, d)| format!("digest.{name}={}:{}", d.rows, d.sha256))
        .collect()
}

/// Parse `digest.<table>=<rows>:<sha256>` lines out of a manifest text.
pub fn parse_digests(manifest_text: &str) -> BTreeMap<String, TableDigest> {
    let mut out = BTreeMap::new();
    for line in manifest_text.lines() {
        let Some(rest) = line.strip_prefix("digest.") else {
            continue;
        };
        let Some((name, value)) = rest.split_once('=') else {
            continue;
        };
        let Some((rows, sha)) = value.split_once(':') else {
            continue;
        };
        if let Ok(rows) = rows.parse::<u64>() {
            out.insert(
                name.to_string(),
                TableDigest {
                    rows,
                    sha256: sha.to_string(),
                },
            );
        }
    }
    out
}

/// Compare the digests recomputed on a restored file against the manifest text.
/// Legacy manifests with no `digest.` lines return `Ok(0)` (nothing was recorded to compare).
/// `Ok(n)` means `n` tables matched; any missing, extra or differing table is `Err`.
pub fn compare_digests(manifest_text: &str, computed: &TableDigests) -> Result<usize, String> {
    let expected = parse_digests(manifest_text);
    if expected.is_empty() {
        return Ok(0);
    }
    let mut problems: Vec<String> = Vec::new();
    for (name, want) in &expected {
        match computed.get(name) {
            None => problems.push(format!("{name}: in manifest, absent from restored file")),
            Some(got) if got != want => problems.push(format!(
                "{name}: manifest {}:{} != restored {}:{}",
                want.rows,
                &want.sha256[..8.min(want.sha256.len())],
                got.rows,
                &got.sha256[..8.min(got.sha256.len())]
            )),
            Some(_) => {}
        }
    }
    for name in computed.keys() {
        if !expected.contains_key(name) {
            problems.push(format!(
                "{name}: present in restored file, absent from manifest"
            ));
        }
    }
    if problems.is_empty() {
        Ok(expected.len())
    } else {
        Err(format!("table digest mismatch: {}", problems.join("; ")))
    }
}

// --- small file helpers shared with backup.rs / verify.rs (moved for the 450-line rule) ---

pub(crate) fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dst = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dst)?;
        } else {
            std::fs::copy(entry.path(), &dst)?;
        }
    }
    Ok(())
}

pub(crate) fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            if let Ok(ft) = e.file_type() {
                if ft.is_dir() {
                    total += dir_size(&e.path());
                } else if let Ok(m) = e.metadata() {
                    total += m.len();
                }
            }
        }
    }
    total
}

pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::Digest as _;
    use std::io::Read as _;
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn human_size(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "K", "M", "G"] {
        if v < 1024.0 {
            return format!("{v:.1}{unit}");
        }
        v /= 1024.0;
    }
    format!("{v:.1}T")
}

pub(crate) fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

pub(crate) fn manifest_value(manifest: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    text.lines().find_map(|l| {
        l.strip_prefix(&format!("{key}="))
            .map(|v| v.trim().to_string())
    })
}

/// spec-51: code-store manifest lines, `code_digest.<table>=<rows>:<sha256>` (same shape as the
/// main store's lines, distinct prefix so the two files never collide in one manifest).
pub fn code_digest_lines(digests: &TableDigests) -> Vec<String> {
    digests
        .iter()
        .map(|(name, d)| format!("code_digest.{name}={}:{}", d.rows, d.sha256))
        .collect()
}

/// Compare the manifest's `code_digest.*` lines against the digests of the restored `code.redb`.
/// Returns `Ok(0)` when the manifest carries no code lines (legacy generations).
pub fn compare_code_digests(manifest_text: &str, computed: &TableDigests) -> Result<usize, String> {
    let plain: String = manifest_text
        .lines()
        .filter_map(|l| l.strip_prefix("code_").map(|rest| format!("{rest}\n")))
        .collect();
    if plain.is_empty() {
        return Ok(0);
    }
    compare_digests(&plain, computed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_copy_preserves_length_holes_and_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin");
        {
            // 1 MiB of data, a 2 MiB hole, then 512 KiB of data at the tail.
            let mut f = std::fs::File::create(&src).unwrap();
            f.write_all(&vec![7u8; 1024 * 1024]).unwrap();
            f.seek(SeekFrom::Current(2 * 1024 * 1024)).unwrap();
            f.write_all(&vec![9u8; 512 * 1024]).unwrap();
        }
        let report = StdSparseCopier::default().copy_sparse(&src, &dst).unwrap();
        let len = std::fs::metadata(&src).unwrap().len();
        assert_eq!(std::fs::metadata(&dst).unwrap().len(), len);
        assert_eq!(report.apparent_bytes, len);
        assert!(report.written_bytes <= 1024 * 1024 + 512 * 1024);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let blocks_bytes = std::fs::metadata(&dst).unwrap().blocks() * 512;
            assert!(
                blocks_bytes < len,
                "hole must stay a hole: blocks={blocks_bytes} len={len}"
            );
            let src_bytes = std::fs::read(&src).unwrap();
            let dst_bytes = std::fs::read(&dst).unwrap();
            assert_eq!(
                src_bytes, dst_bytes,
                "bytes identical (holes read back as zeros)"
            );
        }
        // Control: a file with no holes is copied byte for byte.
        let src2 = dir.path().join("src2.bin");
        let dst2 = dir.path().join("dst2.bin");
        std::fs::write(&src2, vec![3u8; 300_000]).unwrap();
        StdSparseCopier::default()
            .copy_sparse(&src2, &dst2)
            .unwrap();
        assert_eq!(std::fs::read(&src2).unwrap(), std::fs::read(&dst2).unwrap());
    }

    #[test]
    fn space_guard_refuses_low_space_and_passes_at_the_reserve() {
        // total 1000 -> 10% = 100; allocated 10 -> 3x = 30 -> required 100.
        assert!(space_guard(50, 1000, 10).is_err());
        let r = space_guard(110, 1000, 10).unwrap();
        assert_eq!(r, 100, "10% of the volume wins here");
        assert!(
            space_guard(109, 1000, 10).is_err(),
            "one byte short of the reserve refuses"
        );
        // large allocation -> 3x = 3000 wins over 10% (100)
        let r2 = space_guard(4_000, 1_000, 1_000).unwrap();
        assert_eq!(r2, 3_000, "3x allocated wins here");
        assert!(space_guard(3_999, 1_000, 1_000).is_err());
    }

    #[test]
    fn backup_manifest_digest_lines_round_trip() {
        let mut d: TableDigests = BTreeMap::new();
        d.insert(
            "items".to_string(),
            TableDigest {
                rows: 3,
                sha256: "aa".repeat(32),
            },
        );
        d.insert(
            "tag_index".to_string(),
            TableDigest {
                rows: 5,
                sha256: "bb".repeat(32),
            },
        );
        let lines = digest_lines(&d);
        assert_eq!(lines[0], format!("digest.items=3:{}", "aa".repeat(32)));
        let manifest = format!(
            "# amem backup manifest\n{}
",
            lines.join(
                "
"
            )
        );
        let parsed = parse_digests(&manifest);
        assert_eq!(parsed, d);
        assert_eq!(compare_digests(&manifest, &d).unwrap(), 2);
        // one changed row count -> mismatch naming the table
        let mut changed = d.clone();
        changed.get_mut("items").unwrap().rows = 4;
        let err = compare_digests(&manifest, &changed).unwrap_err();
        assert!(err.contains("items"), "{err}");
        // missing table in the restored file
        changed.remove("tag_index");
        assert!(
            compare_digests(&manifest, &changed)
                .unwrap_err()
                .contains("tag_index")
        );
        // extra table in the restored file
        let mut extra = d.clone();
        extra.insert(
            "zzz".into(),
            TableDigest {
                rows: 0,
                sha256: "cc".repeat(32),
            },
        );
        assert!(
            compare_digests(&manifest, &extra)
                .unwrap_err()
                .contains("zzz")
        );
        // legacy manifest with no digest lines -> nothing to compare, Ok(0) (not a failure)
        assert_eq!(
            compare_digests("# amem backup manifest\nlive_items=3\n", &d).unwrap(),
            0
        );
    }
}
