use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
};

const REPO: &str = "0xEGUEN/kei-archive-bot";
const RELEASE_TAG: &str = "latest-bin";
const BIN_DIR: &str = ".bin";
const BIN_NAME: &str = "kei-bot";
const HASH_NAME: &str = "kei-bot.sha256";

fn fetch_text(url: &str) -> Option<String> {
    if let Ok(out) = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "10", "--max-time", "20", url])
        .output()
    {
        if out.status.success() {
            return String::from_utf8(out.stdout).ok().map(|s| s.trim().to_string());
        }
    }

    if let Ok(out) = Command::new("wget")
        .args(["-qO-", "--tries=2", "--timeout=15", url])
        .output()
    {
        if out.status.success() {
            return String::from_utf8(out.stdout).ok().map(|s| s.trim().to_string());
        }
    }

    None
}

fn download_file(url: &str, dest: &Path) -> Result<(), String> {
    let dest_str = dest
        .to_str()
        .ok_or_else(|| "Invalid destination path".to_string())?;

    if let Ok(status) = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "120",
            "-o",
            dest_str,
            url,
        ])
        .status()
    {
        if status.success() {
            return Ok(());
        }
    }

    if let Ok(status) = Command::new("wget")
        .args(["-q", "--tries=2", "--timeout=30", "-O", dest_str, url])
        .status()
    {
        if status.success() {
            return Ok(());
        }
    }

    let _ = fs::remove_file(dest);
    Err(format!("Failed to download {url} (neither curl nor wget succeeded)"))
}

fn compute_file_sha256(path: &Path) -> Option<String> {
    let path_str = path.to_str()?;
    for (cmd, args) in [
        ("sha256sum", vec![path_str]),
        ("shasum", vec!["-a", "256", path_str]),
    ] {
        if let Ok(out) = Command::new(cmd).args(&args).output() {
            if out.status.success() {
                if let Ok(txt) = String::from_utf8(out.stdout) {
                    if let Some(hash) = txt.split_whitespace().next() {
                        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                            return Some(hash.to_ascii_lowercase());
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .map_err(|e| format!("Failed to read metadata: {e}"))?
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).map_err(|e| format!("Failed to chmod +x: {e}"))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn exec_binary(path: &Path) -> ! {
    use std::os::unix::process::CommandExt;
    let err = Command::new(path).exec();
    eprintln!("[Launcher] Failed to exec {}: {err}", path.display());
    process::exit(1);
}

#[cfg(not(unix))]
fn exec_binary(path: &Path) -> ! {
    match Command::new(path)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(status) => process::exit(status.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("[Launcher] Failed to run {}: {err}", path.display());
            process::exit(1);
        }
    }
}

fn fallback_local_cargo() -> ! {
    println!("[Launcher] Building local source (kei-bot/Cargo.toml)...");
    let status = Command::new("cargo")
        .args(["build", "--release", "--manifest-path", "kei-bot/Cargo.toml"])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    match status {
        Ok(s) if s.success() => {
            let bin_name = if cfg!(windows) { "kei-bot.exe" } else { "kei-bot" };
            let local_bin = Path::new("kei-bot/target/release").join(bin_name);
            exec_binary(&local_bin);
        }
        Ok(s) => process::exit(s.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("[Launcher] Failed to invoke cargo: {err}");
            process::exit(1);
        }
    }
}

fn prebuilt_asset_name() -> Option<&'static str> {
    if env::consts::OS != "linux" {
        return None;
    }
    match env::consts::ARCH {
        "x86_64" => Some("kei-bot-linux-x86_64"),
        "aarch64" => Some("kei-bot-linux-aarch64"),
        _ => None,
    }
}

fn ensure_prebuilt_binary(asset: &str) -> Result<PathBuf, String> {
    let bin_dir = Path::new(BIN_DIR);
    fs::create_dir_all(bin_dir).map_err(|e| format!("Failed to create {BIN_DIR}: {e}"))?;

    let bin_path = bin_dir.join(BIN_NAME);
    let hash_path = bin_dir.join(HASH_NAME);
    let tmp_path = bin_dir.join(format!("{BIN_NAME}.tmp"));

    let base_url = format!("https://github.com/{REPO}/releases/download/{RELEASE_TAG}");
    let hash_url = format!("{base_url}/{asset}.sha256");
    let bin_url = format!("{base_url}/{asset}");

    let local_exists = bin_path.is_file() && fs::metadata(&bin_path).map(|m| m.len() > 0).unwrap_or(false);
    let local_hash = fs::read_to_string(&hash_path).ok().map(|s| s.trim().to_string());

    println!("[Launcher] Checking prebuilt binary ({asset})...");
    let remote_hash = fetch_text(&hash_url);

    let parse_sha256 = |txt: &str| -> Option<String> {
        let h = txt.split_whitespace().next()?.to_ascii_lowercase();
        (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
    };

    match (&remote_hash, local_exists, &local_hash) {
        (Some(rh), true, Some(lh)) if !rh.is_empty() && rh == lh => {
            let expected = parse_sha256(rh);
            let actual = compute_file_sha256(&bin_path);
            if let (Some(exp), Some(act)) = (&expected, &actual) {
                if exp == act {
                    println!("[Launcher] Binary already up to date. Starting immediately!");
                    return Ok(bin_path);
                }
                eprintln!("[Launcher] Warning: local binary hash mismatch; re-downloading...");
            } else if expected.is_none() || actual.is_none() {
                eprintln!("[Launcher] Warning: cannot verify local binary hash; re-downloading...");
            }
        }
        (None, true, _) => {
            println!("[Launcher] Could not check latest hash; using existing local binary.");
            return Ok(bin_path);
        }
        _ => {}
    }

    let expected_hash = remote_hash.as_deref().and_then(parse_sha256);
    if expected_hash.is_none() {
        let msg = "Remote SHA-256 manifest unavailable or malformed".to_string();
        if local_exists {
            eprintln!("[Launcher] Warning: {msg}; reusing cached local binary.");
            return Ok(bin_path);
        }
        return Err(msg);
    }

    println!("[Launcher] Downloading prebuilt binary from GitHub Releases...");
    if let Err(err) = download_file(&bin_url, &tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        if local_exists {
            eprintln!("[Launcher] Warning: update download failed ({err}); reusing cached local binary.");
            return Ok(bin_path);
        }
        return Err(err);
    }

    let size = fs::metadata(&tmp_path)
        .map_err(|e| format!("Failed to inspect downloaded file: {e}"))?
        .len();
    if size < 100_000 {
        let _ = fs::remove_file(&tmp_path);
        if local_exists {
            eprintln!("[Launcher] Warning: downloaded binary too small ({size} bytes); reusing cached local binary.");
            return Ok(bin_path);
        }
        return Err(format!("Downloaded file is unexpectedly small ({size} bytes)"));
    }

    if let Some(expected) = expected_hash {
        match compute_file_sha256(&tmp_path) {
            Some(actual) if actual == expected => {}
            Some(actual) => {
                let _ = fs::remove_file(&tmp_path);
                let msg = format!("SHA-256 mismatch (expected {expected}, got {actual})");
                if local_exists {
                    eprintln!("[Launcher] Warning: {msg}; reusing cached local binary.");
                    return Ok(bin_path);
                }
                return Err(msg);
            }
            None => {
                let _ = fs::remove_file(&tmp_path);
                let msg = "Cannot verify SHA-256 (neither sha256sum nor shasum found)".to_string();
                if local_exists {
                    eprintln!("[Launcher] Warning: {msg}; reusing cached local binary.");
                    return Ok(bin_path);
                }
                return Err(msg);
            }
        }
    }

    set_executable(&tmp_path)?;
    fs::rename(&tmp_path, &bin_path).map_err(|e| format!("Failed to install binary: {e}"))?;

    if let Some(rh) = remote_hash {
        if !rh.is_empty() {
            let _ = fs::write(&hash_path, format!("{rh}\n"));
        }
    }

    println!("[Launcher] Binary ready ({:.2} MB).", size as f64 / (1024.0 * 1024.0));
    Ok(bin_path)
}

fn main() {
    if let Some(asset) = prebuilt_asset_name() {
        match ensure_prebuilt_binary(asset) {
            Ok(bin_path) => {
                println!("[Launcher] Starting bot...");
                exec_binary(&bin_path);
            }
            Err(err) => {
                eprintln!("[Launcher] Prebuilt binary unavailable: {err}");
                eprintln!("[Launcher] Make sure the GitHub Actions release 'latest-bin' has finished building.");
                fallback_local_cargo();
            }
        }
    } else {
        fallback_local_cargo();
    }
}
