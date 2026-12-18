//! Install a user-supplied official Soloist archive on the private data partition.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const MAX_UPLOAD: usize = 24 * 1024 * 1024;
const BUSYBOX: &str = "/bin/busybox";
// SHA-256 of the official Linux ARM32 archive and its one executable member.
// Unknown replacements require review. Never execute or unpack an arbitrary upload.
const BUILDS: &[(&str, &str)] = &[
    (
        "42edaacb02bf2119c2e958f087afa65751633f78389dd62c68d5b34c4d538082",
        "c00ea144372342f25fc01044d8708f45a2d6faf0fc62a3e9b5ddcceda5f1533b",
    ),
    (
        "91f5298e4449757cf80217a41e289694b5b9c55bbc9018a1dcde0aaf795d398f",
        "eb13f23bc72f53eb340cd0d965408c53fa82a7327493d571b48e8dcd8f9a996f",
    ),
    (
        "53afb3da623ccaa1298e4cfbc9704911b228d9bc5e4b70d045a5cf60eb8eab1e",
        "292556ef7e7049f8c6aa3842bec5a1c62904bf31a35fd27ce623897db5bd26f0",
    ),
];

pub fn binary(auth_path: &Path) -> PathBuf {
    auth_path.with_file_name("spotify-engine").join("soloist")
}

fn digest(path: &Path) -> io::Result<String> {
    let out = Command::new(BUSYBOX).arg("sha256sum").arg(path).output()?;
    if !out.status.success() {
        return Err(io::Error::other("checksum unavailable"));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .chars()
        .take(64)
        .collect())
}

fn fresh(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub(super) fn install(
    input: &mut impl Read,
    len: usize,
    auth: &Path,
    stop: &AtomicBool,
) -> io::Result<()> {
    if !(1..=MAX_UPLOAD).contains(&len) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dest = binary(auth);
    let dir = dest.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let archive = dir.join("archive.part");
    let candidate = dir.join("soloist.part");
    // The portal serializes uploads. Remove only our interrupted staging files.
    for path in [&archive, &candidate] {
        let _ = fs::remove_file(path);
    }
    let result = (|| {
        let mut file = fresh(&archive)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut remaining = len;
        let mut buf = [0; 16384];
        while remaining > 0 {
            if Instant::now() > deadline || stop.load(Ordering::Acquire) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = remaining.min(buf.len());
            input.read_exact(&mut buf[..n])?;
            io::Write::write_all(&mut file, &buf[..n])?;
            remaining -= n;
        }
        drop(file);
        let hash = digest(&archive)?;
        let (_, expected) = BUILDS
            .iter()
            .find(|(a, _)| *a == hash)
            .ok_or(io::ErrorKind::InvalidData)?;
        let status = Command::new(BUSYBOX)
            .args(["tar", "-xzOf"])
            .arg(&archive)
            .arg("soloist")
            .stdout(Stdio::from(fresh(&candidate)?))
            .status()?;
        if !status.success() || digest(&candidate)? != *expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))?;
        File::open(&candidate)?.sync_all()?;
        if stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if dest.is_file() {
            let backup = dir.join("soloist.previous");
            let _ = fs::remove_file(&backup);
            fs::hard_link(&dest, backup)?;
        }
        fs::rename(&candidate, &dest)?;
        File::open(dir)?.sync_all()
    })();
    let _ = fs::remove_file(archive);
    let _ = fs::remove_file(candidate);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_install_preserves_working_binary_on_failure() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("y2-install-{}", std::process::id()));
        fs::create_dir(&root)?;
        let auth = root.join("auth.json");
        let dest = binary(&auth);
        fs::create_dir(dest.parent().unwrap())?;
        fs::write(&dest, b"working")?;
        let stop = AtomicBool::new(false);
        for len in [0, 4, 12, MAX_UPLOAD + 1] {
            assert!(install(&mut &b"junk"[..], len, &auth, &stop).is_err());
            assert_eq!(fs::read(&dest)?, b"working");
        }
        if let Some(path) = std::env::var_os("Y2_TEST_SOLOIST_ARCHIVE") {
            let mut archive = File::open(path)?;
            let len = archive.metadata()?.len() as usize;
            install(&mut archive, len, &auth, &stop)?;
            assert_eq!(
                fs::read(dest.with_file_name("soloist.previous"))?,
                b"working"
            );
            assert_eq!(dest.metadata()?.permissions().mode() & 0o777, 0o700);
        }
        fs::remove_dir_all(root)
    }
}
