//! Hashes of the Aeron files the checked-in bindings depend on, so a user-supplied Aeron tree
//! that differs fails the build by name instead of linking against mismatched bindings.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

/// Directories whose `.h` files are hashed, relative to the Aeron root.
const HEADER_DIRS: [&str; 3] = [
    "aeron-client/src/main/c",
    "aeron-driver/src/main/c",
    "aeron-archive/src/main/c",
];
/// Single files that are hashed too: the archive codec schema and the version.
const FILES: [&str; 2] = [
    "aeron-archive/src/main/resources/archive/aeron-archive-codecs.xml",
    "version.txt",
];

/// FNV-1a, 64 bits: a drift check against accidental change, not a security check.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The hash of a text file. On Windows it leaves out carriage returns, which Git adds there on checkout.
fn hash_text(path: &Path) -> io::Result<u64> {
    let mut bytes = fs::read(path)?;
    if cfg!(windows) {
        bytes.retain(|&b| b != b'\r');
    }
    Ok(fnv1a(&bytes))
}

/// Path (with `/` separators, relative to `root`) to hash, for every covered file in `root`.
pub fn compute(root: &Path) -> io::Result<BTreeMap<String, u64>> {
    let mut hashes = BTreeMap::new();
    for dir in HEADER_DIRS {
        collect_headers(root, &root.join(dir), &mut hashes)?;
    }
    for file in FILES {
        let path = root.join(file);
        if path.is_file() {
            hashes.insert(file.to_string(), hash_text(&path)?);
        }
    }
    Ok(hashes)
}

fn collect_headers(root: &Path, dir: &Path, hashes: &mut BTreeMap<String, u64>) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_headers(root, &path, hashes)?;
        } else if path.extension().is_some_and(|e| e == "h") {
            let rel = path.strip_prefix(root).map_err(io::Error::other)?;
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            hashes.insert(rel, hash_text(&path)?);
        }
    }
    Ok(())
}

/// One `<16 hex digits> <path>` line per file, sorted by path.
#[allow(dead_code)] // used by tools/regen, not the build script
pub fn render(hashes: &BTreeMap<String, u64>) -> String {
    hashes
        .iter()
        .map(|(path, hash)| format!("{hash:016x} {path}\n"))
        .collect()
}

/// Reads what [`render`] wrote.
pub fn parse(text: &str) -> Result<BTreeMap<String, u64>, String> {
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (hash, path) = line
                .split_once(' ')
                .ok_or_else(|| format!("bad manifest line `{line}`"))?;
            let hash = u64::from_str_radix(hash, 16).map_err(|e| format!("bad hash in `{line}`: {e}"))?;
            Ok((path.to_string(), hash))
        })
        .collect()
}

/// One line per file that is missing, extra or different; empty when the trees match.
pub fn differences(expected: &BTreeMap<String, u64>, actual: &BTreeMap<String, u64>) -> Vec<String> {
    let mut out = Vec::new();
    for (path, hash) in expected {
        match actual.get(path) {
            None => out.push(format!("missing: {path}")),
            Some(h) if h != hash => out.push(format!("different: {path}")),
            Some(_) => {}
        }
    }
    out.extend(
        actual
            .keys()
            .filter(|p| !expected.contains_key(*p))
            .map(|p| format!("extra: {p}")),
    );
    out
}
