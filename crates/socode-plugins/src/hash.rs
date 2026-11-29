//! The content hash of a plugin folder: SHA-256 over every regular file's
//! relative path and bytes, in byte order of the paths, with a domain tag.
//! It names install folders and is part of consent for tiers that run code.
//! See `docs/native/plugins/packaging.md` §2.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Error, Result};

const DOMAIN: &[u8] = b"socode-plugin-tree-v1\0";

pub const MAX_FILES: usize = 2_000;
/// Total size of everything but native binaries.
pub const MAX_TREE_BYTES: u64 = 50 * 1024 * 1024;
/// Each native binary named in `main`.
pub const MAX_BINARY_BYTES: u64 = 200 * 1024 * 1024;

/// Files skipped wherever they are: Finder litter that would make a
/// development folder's hash change on its own.
const SKIPPED_NAMES: &[&str] = &[".DS_Store"];

/// One file of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `/`-separated, relative to the root.
    pub path: String,
    pub size: u64,
}

/// Lists the regular files under `root` in hash order. `binaries` are paths
/// (relative, `/`-separated) allowed up to `MAX_BINARY_BYTES` and left out
/// of the tree size limit.
pub fn list_files(root: &Path, binaries: &[&str]) -> Result<Vec<Entry>> {
    let mut files = BTreeMap::new();
    let mut lowercase = BTreeMap::new();
    walk(root, root, &mut files, &mut lowercase)?;
    if files.len() > MAX_FILES {
        return Err(Error::new(
            "plugin_too_large",
            format!("the plugin has {} files; at most {MAX_FILES}", files.len()),
        ));
    }
    let mut total = 0u64;
    for (path, size) in &files {
        if binaries.contains(&path.as_str()) {
            if *size > MAX_BINARY_BYTES {
                return Err(Error::new(
                    "plugin_too_large",
                    format!("{path} is larger than {} MiB", MAX_BINARY_BYTES >> 20),
                ));
            }
        } else {
            total += size;
        }
    }
    if total > MAX_TREE_BYTES {
        return Err(Error::new(
            "plugin_too_large",
            format!(
                "the plugin's files add up to more than {} MiB",
                MAX_TREE_BYTES >> 20
            ),
        ));
    }
    Ok(files
        .into_iter()
        .map(|(path, size)| Entry { path, size })
        .collect())
}

fn walk(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<String, u64>,
    lowercase: &mut BTreeMap<String, String>,
) -> Result<()> {
    let entries = std::fs::read_dir(dir).map_err(|e| Error::io(dir.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(dir.display(), e))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            Error::invalid(format!("{} has a name that is not UTF-8", path.display()))
        })?;
        if dir == root && name == ".git" {
            continue;
        }
        if SKIPPED_NAMES.contains(&name) {
            continue;
        }
        // symlink_metadata: never follow links out of the plugin.
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Error::io(path.display(), e))?;
        let relative = relative_path(root, &path)?;
        if meta.file_type().is_symlink() {
            return Err(Error::invalid(format!(
                "{relative} is a symbolic link; plugins cannot contain links"
            )));
        }
        if meta.is_dir() {
            walk(root, &path, files, lowercase)?;
        } else if meta.is_file() {
            if files.len() >= MAX_FILES {
                return Err(Error::new(
                    "plugin_too_large",
                    format!("the plugin has more than {MAX_FILES} files"),
                ));
            }
            if let Some(other) = lowercase.insert(relative.to_lowercase(), relative.clone()) {
                return Err(Error::invalid(format!(
                    "{relative} and {other} differ only by case"
                )));
            }
            files.insert(relative, meta.len());
        } else {
            return Err(Error::invalid(format!(
                "{relative} is not a regular file or folder"
            )));
        }
    }
    Ok(())
}

fn relative_path(root: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| Error::invalid(format!("{} is outside the plugin", path.display())))?;
    let parts: Vec<&str> = relative
        .components()
        .map(|c| c.as_os_str().to_str().unwrap_or_default())
        .collect();
    Ok(parts.join("/"))
}

/// The content hash of the tree at `root`, lowercase hex.
pub fn tree_hash(root: &Path, binaries: &[&str]) -> Result<String> {
    let files = list_files(root, binaries)?;
    hash_files(root, &files)
}

/// Hashes an already listed tree. Fails if a file changed size while read.
pub fn hash_files(root: &Path, files: &[Entry]) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN);
    let mut buffer = vec![0u8; 64 * 1024];
    for entry in files {
        hasher.update((entry.path.len() as u64).to_be_bytes());
        hasher.update(entry.path.as_bytes());
        hasher.update(entry.size.to_be_bytes());
        let full: PathBuf = root.join(&entry.path);
        let mut file = std::fs::File::open(&full).map_err(|e| Error::io(full.display(), e))?;
        let mut read = 0u64;
        loop {
            let n = file
                .read(&mut buffer)
                .map_err(|e| Error::io(full.display(), e))?;
            if n == 0 {
                break;
            }
            read += n as u64;
            if read > entry.size {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        if read != entry.size {
            return Err(Error::new(
                "plugin_changed",
                format!("{} changed while it was read", entry.path),
            ));
        }
    }
    Ok(hex(&hasher.finalize()))
}

/// SHA-256 of bytes, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        }
        dir
    }

    #[test]
    fn same_tree_same_hash_and_order_independent() {
        let a = tree(&[("a.json", "1"), ("themes/b.json", "2")]);
        let b = tree(&[("themes/b.json", "2"), ("a.json", "1")]);
        assert_eq!(
            tree_hash(a.path(), &[]).unwrap(),
            tree_hash(b.path(), &[]).unwrap()
        );
    }

    #[test]
    fn content_path_and_framing_change_the_hash() {
        let base = tree_hash(tree(&[("a", "xy")]).path(), &[]).unwrap();
        assert_ne!(base, tree_hash(tree(&[("a", "xz")]).path(), &[]).unwrap());
        assert_ne!(base, tree_hash(tree(&[("b", "xy")]).path(), &[]).unwrap());
        // Moving bytes between path and content must not collide.
        let one = tree_hash(tree(&[("ab", "c")]).path(), &[]).unwrap();
        let two = tree_hash(tree(&[("a", "bc")]).path(), &[]).unwrap();
        assert_ne!(one, two);
    }

    #[test]
    fn git_and_finder_files_are_skipped() {
        let plain = tree(&[("a", "1")]);
        let noisy = tree(&[("a", "1"), (".git/HEAD", "ref"), ("sub/.DS_Store", "x")]);
        assert_eq!(
            tree_hash(plain.path(), &[]).unwrap(),
            tree_hash(noisy.path(), &[]).unwrap()
        );
        // Only the root .git is skipped.
        let nested = tree(&[("a", "1"), ("sub/.git/HEAD", "ref")]);
        assert_ne!(
            tree_hash(plain.path(), &[]).unwrap(),
            tree_hash(nested.path(), &[]).unwrap()
        );
    }

    #[test]
    fn symlinks_are_refused() {
        let dir = tree(&[("a", "1")]);
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("link")).unwrap();
        assert!(tree_hash(dir.path(), &[]).is_err());
    }

    #[test]
    fn known_vector() {
        // Pins the algorithm: changing it changes every install folder.
        let dir = tree(&[("socode-plugin.json", "{}")]);
        let mut expected = Sha256::new();
        expected.update(DOMAIN);
        expected.update(18u64.to_be_bytes());
        expected.update(b"socode-plugin.json");
        expected.update(2u64.to_be_bytes());
        expected.update(b"{}");
        assert_eq!(
            tree_hash(dir.path(), &[]).unwrap(),
            hex(&expected.finalize())
        );
    }
}
