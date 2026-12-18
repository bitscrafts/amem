#!/usr/bin/env python3
"""Deploy history and backup retention for the amem binary on a host (spec-44).

Every deploy leaves `amem.bak-<stamp>` beside the live binary; nothing ever collected them and
~/.local/bin reached 6.7 GB / 67 backups (measured 2026-12-18). This records each deploy in
`deploy-history.tsv` (timestamp, sha256, size, backup) and keeps only the newest `--keep` backups
next to the binary, moving the older ones to `--retired-dir` (a different volume when possible)
with their sha256/size/mtime in `MANIFEST.tsv`. Nothing is deleted: moved files stay tracked.

  deploy-retention.py --bin ~/.local/bin/amem --new-backup amem.bak-<stamp> --keep 3
  deploy-retention.py --self-test
"""
import argparse
import hashlib
import os
import shutil
import sys
import tempfile
import time


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def record_deploy(history, bin_path, backup_name):
    st = os.stat(bin_path)
    line = "%s\t%s\t%d\t%s\n" % (
        time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        sha256_of(bin_path),
        st.st_size,
        backup_name or "-",
    )
    os.makedirs(os.path.dirname(history), exist_ok=True)
    with open(history, "a") as f:
        f.write(line)
    return line.strip()


def prune_backups(bin_path, keep, retired_dir):
    bdir = os.path.dirname(bin_path)
    base = os.path.basename(bin_path)
    baks = sorted(
        (n for n in os.listdir(bdir) if n.startswith(base + ".bak-")),
        reverse=True,
    )
    os.makedirs(retired_dir, exist_ok=True)
    manifest = os.path.join(retired_dir, "MANIFEST.tsv")
    new_file = not os.path.exists(manifest)
    moved = []
    with open(manifest, "a") as m:
        if new_file:
            m.write("name\tsize_bytes\tsha256\tmtime_utc\tout_of\n")
        for name in baks[keep:]:
            src = os.path.join(bdir, name)
            st = os.stat(src)
            digest = sha256_of(src)
            dst = os.path.join(retired_dir, name)
            if os.path.exists(dst):
                dst += ".dup-%d" % int(time.time())
            shutil.move(src, dst)
            m.write(
                "%s\t%d\t%s\t%s\t%s\n"
                % (
                    os.path.basename(dst),
                    st.st_size,
                    digest,
                    time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(st.st_mtime)),
                    src,
                )
            )
            moved.append(name)
    return baks[:keep], moved


def self_test():
    with tempfile.TemporaryDirectory() as d:
        binp = os.path.join(d, "bin", "amem")
        os.makedirs(os.path.dirname(binp))
        with open(binp, "wb") as f:
            f.write(b"current")
        for i in range(5):
            with open(binp + ".bak-2026121%dT000000Z" % i, "wb") as f:
                f.write(b"old-%d" % i)
        history = os.path.join(d, "state", "deploy-history.tsv")
        retired = os.path.join(d, "retired")
        record_deploy(history, binp, "amem.bak-20261219T000000Z")
        kept, moved = prune_backups(binp, 3, retired)
        assert len(kept) == 3, kept
        assert len(moved) == 2, moved
        left = [n for n in os.listdir(os.path.dirname(binp)) if ".bak-" in n]
        assert len(left) == 3, left
        # newest kept, oldest moved with a tracked manifest entry
        assert "amem.bak-20261214T000000Z" in left and "amem.bak-20261210T000000Z" not in left, left
        rows = open(os.path.join(retired, "MANIFEST.tsv")).read().splitlines()
        assert len(rows) == 3, rows
        assert rows[1].startswith("amem.bak-20261211T000000Z\t5\t"), rows
        assert rows[2].startswith("amem.bak-20261210T000000Z\t5\t"), rows
        hist = open(history).read().splitlines()
        assert len(hist) == 1 and "amem.bak-20261219T000000Z" in hist[0], hist
        assert len(hist[0].split("\t")[1]) == 64
        # near-miss: unrelated files are never touched
        assert os.path.exists(binp) and not os.path.exists(os.path.join(retired, "amem"))
    print("deploy-retention self-test: ok")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=os.path.expanduser("~/.local/bin/amem"))
    ap.add_argument("--new-backup", default="")
    ap.add_argument("--keep", type=int, default=3)
    ap.add_argument("--history", default=os.path.expanduser("~/.local/share/amem/deploy-history.tsv"))
    ap.add_argument("--retired-dir", default=os.path.expanduser("~/.local/share/amem/retired-bin"))
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not os.path.isfile(a.bin):
        print("ERROR: binary not found: %s" % a.bin, file=sys.stderr)
        return 2
    line = record_deploy(a.history, a.bin, a.new_backup)
    kept, moved = prune_backups(a.bin, max(1, a.keep), a.retired_dir)
    print("deploy-history: %s" % line)
    print("retention: kept=%d moved_to_archive=%d (%s)" % (len(kept), len(moved), a.retired_dir))
    return 0


if __name__ == "__main__":
    sys.exit(main())
