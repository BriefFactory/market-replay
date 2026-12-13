//! Offline manifest creation and selective range restore into a dedicated, locked destination.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    error::Error,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;
const CHUNK: usize = 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    chunk_bytes: usize,
    files: Vec<Entry>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
    chunks: Vec<String>,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn regular(p: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(p)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err("reparse point rejected".into());
        }
    }
    if (dir && !m.is_dir()) || (!dir && !m.is_file()) {
        return Err(format!("unexpected file type: {}", p.display()).into());
    }
    Ok(())
}
fn safe(path: &str) -> bool {
    path.len() <= 4096
        && path.split('/').all(|s| {
            let base = s.split('.').next().unwrap_or("").to_ascii_uppercase();
            !s.is_empty()
                && s != "."
                && s != ".."
                && !s.ends_with([' ', '.'])
                && !s
                    .chars()
                    .any(|c| c.is_control() || "<>:\"\\|?*".contains(c))
                && !matches!(
                    base.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !(base.starts_with("COM") || base.starts_with("LPT"))
                    .then(|| &base[3..])
                    .is_some_and(|n| {
                        matches!(
                            n,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
        })
}
fn inspect(path: &Path, name: String) -> Result<Entry> {
    regular(path, false)?;
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut buf = vec![0; CHUNK];
    let mut sha = Sha256::new();
    let mut chunks = Vec::new();
    for i in 0..len.div_ceil(CHUNK as u64) {
        let n = (len - i * CHUNK as u64).min(CHUNK as u64) as usize;
        f.read_exact(&mut buf[..n])?;
        chunks.push(hash(&buf[..n]));
        sha.update(&buf[..n]);
    }
    if f.read(&mut buf[..1])? != 0 {
        return Err("source size changed".into());
    }
    Ok(Entry {
        path: name,
        bytes: len,
        sha256: format!("{:x}", sha.finalize()),
        chunks,
    })
}
fn tree(root: &Path, dir: &Path, entries: &mut Vec<Entry>) -> Result<()> {
    regular(dir, true)?;
    for item in fs::read_dir(dir)? {
        let p = item?.path();
        let name = p
            .strip_prefix(root)?
            .components()
            .map(|c| c.as_os_str().to_str().ok_or("non-UTF8 filename"))
            .collect::<std::result::Result<Vec<_>, _>>()?
            .join("/");
        if !safe(&name) {
            return Err(format!("unsupported portable path {name}").into());
        }
        if fs::symlink_metadata(&p)?.is_dir() {
            tree(root, &p, entries)?
        } else {
            entries.push(inspect(&p, name)?);
        }
    }
    Ok(())
}
fn validate(m: &Manifest) -> Result<()> {
    if m.version != 1 || m.chunk_bytes != CHUNK {
        return Err("unsupported manifest".into());
    }
    let mut paths = BTreeSet::new();
    let digest = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    for f in &m.files {
        if !safe(&f.path)
            || !paths.insert(f.path.to_lowercase())
            || !digest(&f.sha256)
            || f.chunks.iter().any(|s| !digest(s))
            || f.chunks.len() as u64 != f.bytes.div_ceil(CHUNK as u64)
        {
            return Err("invalid paths, sizes or hashes".into());
        }
    }
    for p in &paths {
        for (i, _) in p.match_indices('/') {
            if paths.contains(&p[..i]) {
                return Err("path prefix collision".into());
            }
        }
    }
    Ok(())
}
fn subpath(root: &Path, name: &str, create: bool) -> Result<PathBuf> {
    regular(root, true)?;
    let mut p = root.to_path_buf();
    let parts: Vec<_> = name.split('/').collect();
    for s in &parts[..parts.len() - 1] {
        p.push(s);
        if create && !p.try_exists()? {
            fs::create_dir(&p)?;
        }
        regular(&p, true)?;
    }
    p.push(parts.last().unwrap());
    if fs::symlink_metadata(&p).is_ok() {
        regular(&p, false)?;
    }
    Ok(p)
}
fn fetch(source: &str, name: &str, offset: u64, b: &mut [u8]) -> Result<()> {
    if let Some(remote) = source.strip_prefix("rclone=") {
        let (alias, base) = remote
            .split_once(':')
            .ok_or("expected named rclone remote:prefix")?;
        if alias.is_empty()
            || !alias
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            || alias.starts_with('-')
            || (!base.is_empty() && !safe(base))
        {
            return Err("invalid named rclone source".into());
        }
        let obj = format!(
            "{alias}:{}{name}",
            if base.is_empty() {
                String::new()
            } else {
                format!("{base}/")
            }
        );
        let exe = env::var_os("RCLONE_EXE").unwrap_or_else(|| "rclone".into());
        let mut child = Command::new(exe)
            .args([
                "cat",
                &obj,
                "--offset",
                &offset.to_string(),
                "--count",
                &b.len().to_string(),
                "--retries",
                "1",
                "--low-level-retries",
                "1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut out = child.stdout.take().ok_or("missing rclone pipe")?;
        let result = out.read_exact(b).and_then(|_| {
            if out.read(&mut [0])? == 0 {
                Ok(())
            } else {
                Err(std::io::Error::other("oversized range"))
            }
        });
        drop(out);
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        result?;
        if !status.success() {
            return Err("rclone range request failed".into());
        }
    } else {
        let mut f = File::open(subpath(Path::new(source), name, false)?)?;
        f.seek(SeekFrom::Start(offset))?;
        f.read_exact(b)?;
    }
    Ok(())
}
fn complete(path: &Path, entry: &Entry) -> Result<bool> {
    Ok(inspect(path, String::new())?.sha256 == entry.sha256
        && path.metadata()?.len() == entry.bytes)
}
fn restore(
    m: &Manifest,
    id: &str,
    source: &str,
    out: &Path,
    limit: Option<u64>,
    seed: Option<&Path>,
) -> Result<Value> {
    match fs::create_dir(out) {
        Ok(()) => {
            fs::create_dir(out.join("data"))?;
            fs::create_dir(out.join("work"))?;
            let mut marker = File::create_new(out.join("manifest.id"))?;
            marker.write_all(id.as_bytes())?;
            marker.sync_all()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    regular(out, true)?;
    let marker = out.join("manifest.id");
    regular(&marker, false)?;
    let mut lock = OpenOptions::new().read(true).write(true).open(&marker)?;
    lock.try_lock()?;
    let mut owner = Vec::new();
    (&mut lock).take(65).read_to_end(&mut owner)?;
    if owner != id.as_bytes() {
        return Err("destination belongs to another manifest".into());
    }
    let data = out.join("data");
    let work = out.join("work");
    regular(&work, true)?;
    regular(&data, true)?;
    let mut transferred = 0u64;
    let mut fetched = 0u64;
    let mut reused = 0u64;
    let mut verified = 0;
    let mut buf = vec![0; CHUNK];
    for (i, f) in m.files.iter().enumerate() {
        let dst = subpath(&data, &f.path, true)?;
        if dst.try_exists()? {
            if !complete(&dst, f)? {
                return Err(format!(
                    "published file differs: {}; preserve it and restore to a fresh directory",
                    f.path
                )
                .into());
            }
            verified += 1;
            reused += f.bytes;
            continue;
        }
        let staging = work.join(format!("{i}.part"));
        let mut partial = match File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&staging)
        {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                regular(&staging, false)?;
                File::options().read(true).write(true).open(&staging)?
            }
            Err(e) => return Err(e.into()),
        };
        let mut donor = if let Some(root) = seed {
            match subpath(root, &f.path, false).and_then(|p| Ok(File::open(p)?)) {
                Ok(file) => Some(file),
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
                {
                    None
                }
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        for (j, expected) in f.chunks.iter().enumerate() {
            let pos = j as u64 * CHUNK as u64;
            let n = (f.bytes - pos).min(CHUNK as u64) as usize;
            let b = &mut buf[..n];
            partial.seek(SeekFrom::Start(pos))?;
            if partial.metadata()?.len() >= pos + n as u64 {
                partial.read_exact(b)?;
                if hash(b) == *expected {
                    reused += n as u64;
                    continue;
                }
            }
            if let Some(file) = &mut donor
                && file.metadata()?.len() >= pos + n as u64
            {
                file.seek(SeekFrom::Start(pos))?;
                file.read_exact(b)?;
                if hash(b) == *expected {
                    partial.seek(SeekFrom::Start(pos))?;
                    partial.write_all(b)?;
                    reused += n as u64;
                    continue;
                }
            }
            if limit.is_some_and(|max| fetched >= max) {
                partial.sync_all()?;
                return Ok(
                    json!({"state":"checkpoint","source_bytes":transferred,"fetched_chunks":fetched,"reused_bytes":reused,"verified_files":verified}),
                );
            }
            fetch(source, &f.path, pos, b)?;
            if hash(b) != *expected {
                return Err(format!("source hash mismatch: {} chunk {j}", f.path).into());
            }
            partial.seek(SeekFrom::Start(pos))?;
            partial.write_all(b)?;
            transferred += n as u64;
            fetched += 1;
        }
        partial.set_len(f.bytes)?;
        partial.sync_all()?;
        drop(partial);
        if !complete(&staging, f)? {
            return Err("whole-file verification failed".into());
        }
        fs::hard_link(&staging, &dst)?;
        fs::remove_file(staging)?;
        verified += 1;
    }
    Ok(
        json!({"state":"verified","source_bytes":transferred,"fetched_chunks":fetched,"reused_bytes":reused,"verified_files":verified}),
    )
}
fn run(a: &[String]) -> Result<Value> {
    if let [cmd, src, out] = a
        && cmd == "manifest"
    {
        let root = Path::new(src).canonicalize()?;
        let dest = std::path::absolute(out)?;
        let parent = dest
            .parent()
            .ok_or("manifest needs a parent")?
            .canonicalize()?;
        if parent.starts_with(&root) {
            return Err("manifest must be outside source tree".into());
        }
        let mut files = Vec::new();
        tree(&root, &root, &mut files)?;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let m = Manifest {
            version: 1,
            chunk_bytes: CHUNK,
            files,
        };
        validate(&m)?;
        let bytes = serde_json::to_vec(&m)?;
        let mut writer = File::create_new(out)?;
        writer.write_all(&bytes)?;
        writer.sync_all()?;
        return Ok(json!({"files":m.files.len(),"manifest_sha256":hash(&bytes)}));
    }
    if a.len() >= 2 {
        let bytes = fs::read(&a[1])?;
        let m: Manifest = serde_json::from_slice(&bytes)?;
        validate(&m)?;
        match a {
            [cmd, _, source, damaged, out] if cmd == "recover" => {
                return restore(
                    &m,
                    &hash(&bytes),
                    source,
                    Path::new(out),
                    None,
                    Some(Path::new(damaged)),
                );
            }
            [cmd, _, source, out, ..] if cmd == "restore" && a.len() <= 5 => {
                return restore(
                    &m,
                    &hash(&bytes),
                    source,
                    Path::new(out),
                    a.get(4).map(|n| n.parse()).transpose()?,
                    None,
                );
            }
            [cmd, _, root] if cmd == "verify" => {
                for f in &m.files {
                    if !complete(&subpath(Path::new(root), &f.path, false)?, f)? {
                        return Err(format!("verification failed: {}", f.path).into());
                    }
                }
                return Ok(json!({"state":"verified","files":m.files.len()}));
            }
            _ => (),
        }
    }
    Err("usage: restore-verify manifest SOURCE NEW_MANIFEST | restore MANIFEST SOURCE_OR_rclone=alias:prefix OWNED_OUT [MAX_FETCHED_CHUNKS] | recover MANIFEST SOURCE DAMAGED_TREE OWNED_OUT | verify MANIFEST RESTORED_TREE".into())
}
fn main() {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
