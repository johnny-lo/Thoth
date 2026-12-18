use crate::config::Paths;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

const CHUNK_BYTES: usize = 64 * 1024;

pub fn sha256_file(src: &Path) -> Result<(String, u64)> {
    let mut f =
        std::fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = f
            .read(&mut buf)
            .with_context(|| format!("reading {}", src.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = hasher.finalize();
    Ok((digest.iter().map(|b| format!("{b:02x}")).collect(), total))
}

fn temp_name(dir: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".tmp-{}-{}", std::process::id(), stamp))
}

fn commit_temp(temp: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        let _ = std::fs::remove_file(temp);
        return Ok(());
    }
    if let Err(e) = std::fs::rename(temp, dest) {
        let _ = std::fs::remove_file(temp);
        return Err(e).with_context(|| format!("renaming into {}", dest.display()));
    }
    Ok(())
}

pub fn put_bytes_into(dir: &Path, bytes: &[u8]) -> Result<(String, u64, PathBuf)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let sha = crate::ids::sha256_hex(bytes);
    let dest = dir.join(&sha);
    if !dest.exists() {
        let temp = temp_name(dir);
        std::fs::write(&temp, bytes)
            .with_context(|| format!("writing {}", temp.display()))?;
        commit_temp(&temp, &dest)?;
    }
    Ok((sha, bytes.len() as u64, dest))
}

pub fn put_file_into(dir: &Path, src: &Path) -> Result<(String, u64, PathBuf)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let (sha, bytes) = sha256_file(src)?;
    let dest = dir.join(&sha);
    if !dest.exists() {
        let temp = temp_name(dir);
        std::fs::copy(src, &temp)
            .with_context(|| format!("copying {} to {}", src.display(), temp.display()))?;
        commit_temp(&temp, &dest)?;
    }
    Ok((sha, bytes, dest))
}

pub fn put_bytes(paths: &Paths, repo_id: &str, bytes: &[u8]) -> Result<(String, u64, PathBuf)> {
    put_bytes_into(&paths.blobs_dir(repo_id), bytes)
}

pub fn put_file(paths: &Paths, repo_id: &str, src: &Path) -> Result<(String, u64, PathBuf)> {
    put_file_into(&paths.blobs_dir(repo_id), src)
}

#[allow(dead_code)]
pub fn get_path(paths: &Paths, repo_id: &str, sha256: &str) -> Option<PathBuf> {
    let p = paths.blobs_dir(repo_id).join(sha256);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

pub fn verify(path: &Path, expected_sha256: &str) -> bool {
    match sha256_file(path) {
        Ok((actual, _)) => actual == expected_sha256,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq_1_to_20000() -> String {
        (1..=20000).map(|n| format!("{n}\n")).collect()
    }

    #[test]
    fn put_bytes_is_content_addressed_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let (sha, bytes, path) = put_bytes_into(dir.path(), b"hello").unwrap();
        assert_eq!(
            sha,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(bytes, 5);
        assert_eq!(path, dir.path().join(&sha));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");

        let before = std::fs::metadata(&path).unwrap().len();
        let (sha2, bytes2, path2) = put_bytes_into(dir.path(), b"hello").unwrap();
        assert_eq!((sha2, bytes2, path2), (sha, bytes, path.clone()));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), before);

        let leftovers: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn put_file_streams_and_agrees_with_put_bytes() {
        let src_dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let body = seq_1_to_20000();
        assert_eq!(body.len(), 108_894, "the Phase 0 persistedOutputSize");
        let src = src_dir.path().join("tool-output.txt");
        std::fs::write(&src, &body).unwrap();

        let (sha_file, bytes_file, path) = put_file_into(store.path(), &src).unwrap();
        let (sha_mem, bytes_mem, _) = put_bytes_into(store.path(), body.as_bytes()).unwrap();
        assert_eq!(sha_file, sha_mem, "streaming and in-memory digests must agree");
        assert_eq!(bytes_file, 108_894);
        assert_eq!(bytes_mem, 108_894);
        assert_eq!(std::fs::read(&path).unwrap().len(), 108_894);

        let (sha_direct, bytes_direct) = sha256_file(&src).unwrap();
        assert_eq!(sha_direct, sha_file);
        assert_eq!(bytes_direct, 108_894);
    }

    #[test]
    fn verify_accepts_the_stored_bytes_and_rejects_tampering_or_absence() {
        let dir = tempfile::tempdir().unwrap();
        let (sha, _, path) = put_bytes_into(dir.path(), b"evidence bytes").unwrap();
        assert!(verify(&path, &sha));

        std::fs::write(&path, b"tampered bytes").unwrap();
        assert!(!verify(&path, &sha));

        std::fs::remove_file(&path).unwrap();
        assert!(!verify(&path, &sha));
        assert!(!verify(&dir.path().join("never-existed"), &sha));
    }

    #[test]
    fn get_path_finds_a_stored_blob_and_misses_an_unknown_one() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let (sha, _, path) = put_bytes(&paths, "repo01", b"stored").unwrap();
        assert_eq!(path, paths.blobs_dir("repo01").join(&sha));
        assert_eq!(get_path(&paths, "repo01", &sha), Some(path));
        assert_eq!(get_path(&paths, "repo01", "deadbeef"), None);
        assert_eq!(get_path(&paths, "other-repo", &sha), None);

        let src = home.path().join("src.txt");
        std::fs::write(&src, b"from a file").unwrap();
        let (fsha, fbytes, fpath) = put_file(&paths, "repo01", &src).unwrap();
        assert_eq!(fbytes, 11);
        assert!(fpath.is_file());
        assert!(verify(&fpath, &fsha));
    }
}
