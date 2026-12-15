//! CLI version reporting and GitHub Release self-update support.

use std::cmp::Ordering;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

use crate::i18n::I18n;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO_SLUG: &str = "superMC5657/jbgit";
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/superMC5657/jbgit/releases/latest";
pub const CARGO_INSTALL_CMD: &str =
    "cargo install --git https://github.com/superMC5657/jbgit.git jbgit-tui";

/// Formats the human-readable CLI version string.
pub fn format_version_info() -> String {
    format!(
        "jbgit {} ({} {})",
        VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Removes a leftover `<exe>.old` binary left behind by an earlier Windows self-update.
pub fn cleanup_stale_old_exe() {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    let Some(old_path) = backup_exe_path(&current_exe) else {
        return;
    };
    if let Ok(meta) = fs::symlink_metadata(&old_path)
        && meta.file_type().is_file()
    {
        let _ = fs::remove_file(&old_path);
    }
}

fn backup_exe_path(exe: &Path) -> Option<PathBuf> {
    let name = exe.file_name()?.to_str()?;
    Some(exe.with_file_name(format!("{name}.old")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseTarget {
    pub asset_name: String,
    pub binary_name: &'static str,
    pub archive_kind: ArchiveKind,
}

/// Resolves the expected GitHub Release archive name for `(os, arch, tag)` matching
/// `.github/workflows/release.yml`.
pub fn release_target_for(os: &str, arch: &str, tag: &str) -> Option<ReleaseTarget> {
    match (os, arch) {
        ("windows", "x86_64") => Some(ReleaseTarget {
            asset_name: format!("jbgit-{tag}-windows-x86_64.zip"),
            binary_name: "jbgit.exe",
            archive_kind: ArchiveKind::Zip,
        }),
        ("linux", "x86_64") => Some(ReleaseTarget {
            asset_name: format!("jbgit-{tag}-linux-x86_64.tar.gz"),
            binary_name: "jbgit",
            archive_kind: ArchiveKind::TarGz,
        }),
        ("macos", "aarch64") => Some(ReleaseTarget {
            asset_name: format!("jbgit-{tag}-macos-arm64.tar.gz"),
            binary_name: "jbgit",
            archive_kind: ArchiveKind::TarGz,
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v
            .split_once('+')
            .map(|(core, _)| core)
            .unwrap_or(without_v);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some((c, _)) => (c, None),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| anyhow!("invalid version '{raw}'"))?;
        let minor = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| anyhow!("invalid version '{raw}'"))?;
        let patch = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| anyhow!("invalid version '{raw}'"))?;
        if parts.next().is_some() {
            bail!("invalid version '{raw}'");
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMetadata {
    pub tag_name: String,
    pub assets: Vec<ReleaseAsset>,
}

fn is_safe_https_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() > "https://".len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn validate_https_url(url: &str) -> Result<()> {
    if !is_safe_https_url(url) {
        bail!("refusing non-HTTPS or malformed download URL: '{url}'");
    }
    Ok(())
}

pub fn parse_release_metadata(json_str: &str) -> Result<ReleaseMetadata> {
    let root: serde_json::Value =
        serde_json::from_str(json_str).context("failed to parse GitHub release JSON")?;
    let tag_name = root
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("release metadata missing 'tag_name'"))?
        .to_string();

    let assets = root
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.trim();
                    let url = item.get("browser_download_url")?.as_str()?.trim();
                    if name.is_empty() || !is_safe_https_url(url) {
                        return None;
                    }
                    Some(ReleaseAsset {
                        name: name.to_string(),
                        download_url: url.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(ReleaseMetadata { tag_name, assets })
}

/// Parses a `sha256sum`-format manifest and returns the lowercase hex digest for `asset_name`.
pub fn parse_sha256sums(content: &str, asset_name: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        // `sha256sum -b` prefixes binary filenames with `*`.
        let clean_name = raw_name.strip_prefix('*').unwrap_or(raw_name);
        let file_part = Path::new(clean_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(clean_name);
        if file_part == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Computes the lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    #[rustfmt::skip]
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let rem = (data.len() + 1) % 64;
    let pad_zeros = if rem <= 56 { 56 - rem } else { 64 - rem + 56 };
    let mut padded = Vec::with_capacity(data.len() + 1 + pad_zeros + 8);
    padded.extend_from_slice(data);
    padded.push(0x80);
    padded.resize(padded.len() + pad_zeros, 0);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("failed to open {}", crate::cli_path(path)))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .with_context(|| format!("failed to read {}", crate::cli_path(path)))?;
    Ok(sha256_hex(&buf))
}

enum HttpTarget<'a> {
    Stdout,
    File(&'a Path),
}

fn http_get(
    url: &str,
    accept_json: bool,
    timeout_secs: u64,
    target: HttpTarget<'_>,
) -> Result<Vec<u8>> {
    validate_https_url(url)?;
    let ua = format!("jbgit/{VERSION}");
    let max_time = timeout_secs.to_string();

    let mut curl_cmd = Command::new("curl");
    curl_cmd.args(["-fsSL", "--connect-timeout", "15", "--max-time", &max_time]);
    if accept_json {
        curl_cmd.args(["-H", "Accept: application/vnd.github+json"]);
    }
    curl_cmd.args(["-H", &format!("User-Agent: {ua}")]);
    if let HttpTarget::File(dest) = target {
        curl_cmd.arg("-o").arg(dest);
    }
    let curl = curl_cmd.arg("--").arg(url).output();

    match curl {
        Ok(out) if out.status.success() => return Ok(out.stdout),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!("curl request failed ({}): {}", out.status, stderr.trim());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).context("failed to spawn curl"),
    }

    #[cfg(windows)]
    {
        let script = match target {
            HttpTarget::Stdout => {
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $h = @{ 'User-Agent' = $env:JBGIT_HTTP_UA }; if ($env:JBGIT_HTTP_ACCEPT) { $h['Accept'] = $env:JBGIT_HTTP_ACCEPT }; (Invoke-WebRequest -UseBasicParsing -Uri $env:JBGIT_HTTP_URL -Headers $h).Content"
            }
            HttpTarget::File(_) => {
                "$h = @{ 'User-Agent' = $env:JBGIT_HTTP_UA }; if ($env:JBGIT_HTTP_ACCEPT) { $h['Accept'] = $env:JBGIT_HTTP_ACCEPT }; Invoke-WebRequest -UseBasicParsing -Uri $env:JBGIT_HTTP_URL -OutFile $env:JBGIT_HTTP_OUT -Headers $h"
            }
        };
        let mut ps = Command::new("powershell");
        ps.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("JBGIT_HTTP_URL", url)
            .env("JBGIT_HTTP_UA", &ua);
        if accept_json {
            ps.env("JBGIT_HTTP_ACCEPT", "application/vnd.github+json");
        } else {
            ps.env_remove("JBGIT_HTTP_ACCEPT");
        }
        if let HttpTarget::File(dest) = target {
            ps.env("JBGIT_HTTP_OUT", dest);
        }
        let out = ps
            .output()
            .context("failed to spawn powershell for HTTP request")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "powershell request failed ({}): {}",
                out.status,
                stderr.trim()
            );
        }
        Ok(out.stdout)
    }

    #[cfg(not(windows))]
    {
        let mut wget = Command::new("wget");
        wget.arg("-q").arg(format!("--timeout={timeout_secs}"));
        if accept_json {
            wget.arg("--header=Accept: application/vnd.github+json");
        }
        wget.arg(format!("--user-agent={ua}"));
        match target {
            HttpTarget::Stdout => {
                wget.arg("-O").arg("-");
            }
            HttpTarget::File(dest) => {
                wget.arg("-O").arg(dest);
            }
        }
        let out = wget
            .arg("--")
            .arg(url)
            .output()
            .context("neither curl nor wget was found")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!("wget request failed ({}): {}", out.status, stderr.trim());
        }
        Ok(out.stdout)
    }
}

fn fetch_json(url: &str) -> Result<String> {
    let stdout = http_get(url, true, 60, HttpTarget::Stdout)?;
    String::from_utf8(stdout).context("invalid UTF-8 in release metadata")
}

fn download_file(url: &str, dest: &Path) -> Result<()> {
    http_get(url, false, 300, HttpTarget::File(dest))?;
    Ok(())
}

fn extract_archive(archive_path: &Path, kind: ArchiveKind, dest_dir: &Path) -> Result<()> {
    match kind {
        ArchiveKind::TarGz => {
            let out = Command::new("tar")
                .arg("-xzf")
                .arg(archive_path)
                .arg("-C")
                .arg(dest_dir)
                .output()
                .context("failed to spawn tar")?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                bail!("tar extraction failed ({}): {}", out.status, stderr.trim());
            }
            Ok(())
        }
        ArchiveKind::Zip => {
            #[cfg(windows)]
            {
                let out = Command::new("powershell")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "Expand-Archive -LiteralPath $env:JBGIT_ARCHIVE -DestinationPath $env:JBGIT_DEST -Force",
                    ])
                    .env("JBGIT_ARCHIVE", archive_path)
                    .env("JBGIT_DEST", dest_dir)
                    .output()
                    .context("failed to spawn powershell Expand-Archive")?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    bail!("zip extraction failed ({}): {}", out.status, stderr.trim());
                }
                Ok(())
            }
            #[cfg(not(windows))]
            {
                let out = Command::new("unzip")
                    .arg("-o")
                    .arg(archive_path)
                    .arg("-d")
                    .arg(dest_dir)
                    .output()
                    .context("failed to spawn unzip")?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    bail!(
                        "unzip extraction failed ({}): {}",
                        out.status,
                        stderr.trim()
                    );
                }
                Ok(())
            }
        }
    }
}

/// Finds `binary_name` inside `extract_dir` (checking root and one nested level)
/// without following symlinks (`CS-3.1`).
pub fn find_extracted_binary(extract_dir: &Path, binary_name: &str) -> Result<PathBuf> {
    let direct = extract_dir.join(binary_name);
    if let Ok(meta) = fs::symlink_metadata(&direct)
        && meta.file_type().is_file()
    {
        return Ok(direct);
    }

    for entry in fs::read_dir(extract_dir).context("failed to read extracted directory")? {
        let entry = entry?;
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_dir()
        {
            let nested = path.join(binary_name);
            if let Ok(nmeta) = fs::symlink_metadata(&nested)
                && nmeta.file_type().is_file()
            {
                return Ok(nested);
            }
        }
    }

    bail!("extracted archive does not contain regular file '{binary_name}'");
}

/// Atomically replaces `target_exe` with `new_bin`.
///
/// On Windows, running executables cannot be overwritten in-place, so the existing
/// binary is renamed to `<exe>.old` before moving the staged replacement into place.
pub fn replace_executable_file(new_bin: &Path, target_exe: &Path) -> Result<()> {
    let parent = target_exe.parent().ok_or_else(|| {
        anyhow!(
            "executable path has no parent directory: {}",
            crate::cli_path(target_exe)
        )
    })?;
    let file_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            anyhow!(
                "invalid executable filename: {}",
                crate::cli_path(target_exe)
            )
        })?;

    let staged = parent.join(format!("{file_name}.new.{}", std::process::id()));
    if let Ok(meta) = fs::symlink_metadata(&staged)
        && (meta.file_type().is_file() || meta.file_type().is_symlink())
    {
        let _ = fs::remove_file(&staged);
    }

    fs::copy(new_bin, &staged)
        .with_context(|| format!("failed to stage new binary at {}", crate::cli_path(&staged)))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)) {
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| format!("failed to chmod {}", crate::cli_path(&staged)));
        }
        if let Err(e) = fs::rename(&staged, target_exe) {
            let _ = fs::remove_file(&staged);
            return Err(e)
                .with_context(|| format!("failed to replace {}", crate::cli_path(target_exe)));
        }
    }

    #[cfg(windows)]
    {
        let old_path = backup_exe_path(target_exe).ok_or_else(|| {
            anyhow!(
                "invalid executable filename: {}",
                crate::cli_path(target_exe)
            )
        })?;
        if let Ok(meta) = fs::symlink_metadata(&old_path)
            && (meta.file_type().is_file() || meta.file_type().is_symlink())
            && let Err(e) = fs::remove_file(&old_path)
        {
            let _ = fs::remove_file(&staged);
            return Err(e)
                .with_context(|| format!("failed to remove stale {}", crate::cli_path(&old_path)));
        }

        if fs::symlink_metadata(target_exe).is_ok()
            && let Err(e) = fs::rename(target_exe, &old_path)
        {
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!(
                    "failed to move current binary to {}",
                    crate::cli_path(&old_path)
                )
            });
        }

        if let Err(e) = fs::rename(&staged, target_exe) {
            // Best-effort rollback so the user is never left without `jbgit.exe`.
            let _ = fs::rename(&old_path, target_exe);
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!(
                    "failed to install new binary {}",
                    crate::cli_path(target_exe)
                )
            });
        }

        let _ = fs::remove_file(&old_path);
    }

    Ok(())
}

/// Runs the CLI self-update command against GitHub Releases.
pub fn run_update(check_only: bool, i18n: &I18n) -> Result<()> {
    println!("{}", i18n.t("cli.update_checking"));
    println!(
        "{}",
        i18n.t_fmt("cli.update_current", &[("version", VERSION)])
    );

    let json = fetch_json(LATEST_RELEASE_API_URL)?;
    let release = parse_release_metadata(&json)?;
    let current = SemVer::parse(VERSION)?;
    let latest = SemVer::parse(&release.tag_name)?;

    println!(
        "{}",
        i18n.t_fmt("cli.update_latest", &[("tag", &release.tag_name)])
    );

    if latest <= current {
        println!("{}", i18n.t("cli.update_up_to_date"));
        return Ok(());
    }

    println!(
        "{}",
        i18n.t_fmt(
            "cli.update_available",
            &[("current", VERSION), ("latest", &release.tag_name)],
        )
    );

    if check_only {
        println!("{}", i18n.t("cli.update_check_only_hint"));
        return Ok(());
    }

    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let Some(target) = release_target_for(os, arch, &release.tag_name) else {
        bail!(
            "{}",
            i18n.t_fmt(
                "cli.update_unsupported_target",
                &[("os", os), ("arch", arch), ("cmd", CARGO_INSTALL_CMD)],
            )
        );
    };

    let archive_asset = release
        .assets
        .iter()
        .find(|a| a.name == target.asset_name)
        .ok_or_else(|| {
            anyhow!(
                "release '{}' does not contain expected asset '{}'",
                release.tag_name,
                target.asset_name
            )
        })?;

    let tmp_dir = tempfile::tempdir().context("failed to create temporary directory")?;
    let archive_path = tmp_dir.path().join(&target.asset_name);

    println!(
        "{}",
        i18n.t_fmt("cli.update_downloading", &[("asset", &target.asset_name)])
    );
    download_file(&archive_asset.download_url, &archive_path)?;

    let sums_asset = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .ok_or_else(|| {
            anyhow!(
                "release '{}' does not contain expected asset 'SHA256SUMS.txt'",
                release.tag_name
            )
        })?;
    println!("{}", i18n.t("cli.update_verifying"));
    let sums_path = tmp_dir.path().join("SHA256SUMS.txt");
    download_file(&sums_asset.download_url, &sums_path)?;
    let sums_content = fs::read_to_string(&sums_path)
        .with_context(|| format!("failed to read {}", crate::cli_path(&sums_path)))?;
    let expected = parse_sha256sums(&sums_content, &target.asset_name).ok_or_else(|| {
        anyhow!(
            "SHA256SUMS.txt does not contain checksum for '{}'",
            target.asset_name
        )
    })?;
    let actual = sha256_file(&archive_path)?;
    if actual != expected {
        bail!(
            "SHA-256 mismatch for '{}': expected {expected}, got {actual}",
            target.asset_name
        );
    }

    let extract_dir = tmp_dir.path().join("extract");
    fs::create_dir_all(&extract_dir)?;
    extract_archive(&archive_path, target.archive_kind, &extract_dir)?;
    let new_bin = find_extracted_binary(&extract_dir, target.binary_name)?;

    let raw_exe = std::env::current_exe().context("failed to resolve current executable path")?;
    let target_exe = fs::canonicalize(&raw_exe).unwrap_or(raw_exe);

    println!(
        "{}",
        i18n.t_fmt(
            "cli.update_installing",
            &[("path", &crate::cli_path(&target_exe))],
        )
    );
    replace_executable_file(&new_bin, &target_exe)?;

    println!(
        "{}",
        i18n.t_fmt(
            "cli.update_success",
            &[("current", VERSION), ("latest", &release.tag_name)],
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_info_contains_pkg_version() {
        let info = format_version_info();
        assert!(info.starts_with(&format!("jbgit {VERSION} ")));
        assert!(info.contains(std::env::consts::OS));
        assert!(info.contains(std::env::consts::ARCH));
    }

    #[test]
    fn test_semver_parse_and_ordering() {
        let v023 = SemVer::parse("0.2.3").unwrap();
        let v023_tag = SemVer::parse("v0.2.3").unwrap();
        let v024 = SemVer::parse("v0.2.4").unwrap();
        let v024_rc = SemVer::parse("v0.2.4-rc.1").unwrap();
        let v024_rc2 = SemVer::parse("v0.2.4-rc.2").unwrap();
        let v024_rc10 = SemVer::parse("v0.2.4-rc.10").unwrap();
        let v100 = SemVer::parse("V1.0.0+build.5").unwrap();

        assert_eq!(v023, v023_tag);
        assert!(v023 < v024_rc);
        assert!(v024_rc < v024_rc2);
        assert!(v024_rc2 < v024_rc10);
        assert!(v024_rc10 < v024);
        assert!(v024 < v100);
        assert!(SemVer::parse("not-a-version").is_err());
        assert!(SemVer::parse("1.2").is_err());
        assert!(SemVer::parse("1.2.3.4").is_err());
    }

    #[test]
    fn test_release_target_mapping() {
        let win = release_target_for("windows", "x86_64", "v0.3.0").unwrap();
        assert_eq!(win.asset_name, "jbgit-v0.3.0-windows-x86_64.zip");
        assert_eq!(win.binary_name, "jbgit.exe");
        assert_eq!(win.archive_kind, ArchiveKind::Zip);

        let linux = release_target_for("linux", "x86_64", "v0.3.0").unwrap();
        assert_eq!(linux.asset_name, "jbgit-v0.3.0-linux-x86_64.tar.gz");
        assert_eq!(linux.binary_name, "jbgit");
        assert_eq!(linux.archive_kind, ArchiveKind::TarGz);

        let mac = release_target_for("macos", "aarch64", "v0.3.0").unwrap();
        assert_eq!(mac.asset_name, "jbgit-v0.3.0-macos-arm64.tar.gz");
        assert_eq!(mac.binary_name, "jbgit");
        assert_eq!(mac.archive_kind, ArchiveKind::TarGz);

        assert!(release_target_for("freebsd", "x86_64", "v0.3.0").is_none());
    }

    #[test]
    fn test_parse_release_metadata_and_sha256sums() {
        let json = r#"{
            "tag_name": "v0.2.4",
            "assets": [
                {
                    "name": "jbgit-v0.2.4-windows-x86_64.zip",
                    "browser_download_url": "https://example.invalid/jbgit.zip"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://example.invalid/SHA256SUMS.txt"
                }
            ]
        }"#;
        let meta = parse_release_metadata(json).unwrap();
        assert_eq!(meta.tag_name, "v0.2.4");
        assert_eq!(meta.assets.len(), 2);

        let sums = "\
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  jbgit-v0.2.4-linux-x86_64.tar.gz
ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad *./jbgit-v0.2.4-windows-x86_64.zip
";
        assert_eq!(
            parse_sha256sums(sums, "jbgit-v0.2.4-windows-x86_64.zip").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert!(parse_sha256sums(sums, "missing.tar.gz").is_none());
    }

    #[test]
    fn test_sha256_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn staging_error_shows_native_path() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("安装 files");
        fs::create_dir(&dir).unwrap();
        let canonical = fs::canonicalize(&dir).unwrap();
        let target = canonical.join("jbgit.exe");
        let err = replace_executable_file(&dir.join("missing"), &target).unwrap_err();
        let expected = jbgit_engine::probe::strip_verbatim_prefix(canonical)
            .join(format!("jbgit.exe.new.{}", std::process::id()));
        assert_eq!(
            err.to_string(),
            format!("failed to stage new binary at {}", expected.display())
        );
    }

    #[test]
    fn test_find_extracted_binary_and_replace_executable() {
        let temp = tempfile::tempdir().unwrap();
        let extract = temp.path().join("extract");
        fs::create_dir_all(extract.join("nested")).unwrap();
        let new_bin = extract.join("nested").join("jbgit.exe");
        fs::write(&new_bin, b"new-binary-bytes").unwrap();

        let found = find_extracted_binary(&extract, "jbgit.exe").unwrap();
        assert_eq!(found, new_bin);

        let install_dir = temp.path().join("bin");
        fs::create_dir_all(&install_dir).unwrap();
        let target_exe = install_dir.join("jbgit.exe");
        fs::write(&target_exe, b"old-binary-bytes").unwrap();

        replace_executable_file(&found, &target_exe).unwrap();
        assert_eq!(fs::read(&target_exe).unwrap(), b"new-binary-bytes");
        assert!(!install_dir.join("jbgit.exe.old").exists());
    }

    #[test]
    fn test_https_url_validation_and_metadata_filtering() {
        assert!(validate_https_url("https://github.com/superMC5657/jbgit/releases").is_ok());
        assert!(validate_https_url("http://example.invalid/jbgit.zip").is_err());
        assert!(validate_https_url("-o/tmp/evil").is_err());
        assert!(validate_https_url("https://").is_err());
        assert!(validate_https_url("https://example.invalid/a b").is_err());

        let json = r#"{
            "tag_name": "v0.2.4",
            "assets": [
                {
                    "name": "valid.zip",
                    "browser_download_url": "https://example.invalid/valid.zip"
                },
                {
                    "name": "insecure.zip",
                    "browser_download_url": "http://example.invalid/insecure.zip"
                },
                {
                    "name": "flag.zip",
                    "browser_download_url": "--output=/tmp/pwn"
                }
            ]
        }"#;
        let meta = parse_release_metadata(json).unwrap();
        assert_eq!(meta.assets.len(), 1);
        assert_eq!(meta.assets[0].name, "valid.zip");
    }
}
