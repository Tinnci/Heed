use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn emit_rerun_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn main() {
    let dot_git = Path::new("../.git");
    if dot_git.is_file() {
        emit_rerun_if_exists(dot_git);
    }
    for rel in ["HEAD", "index", "refs/heads", "refs/tags", "packed-refs"] {
        if let Some(resolved) = git(&["rev-parse", "--git-path", rel]) {
            emit_rerun_if_exists(Path::new(&resolved));
        } else {
            emit_rerun_if_exists(&dot_git.join(rel));
        }
    }

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let expected_tag = format!("v{pkg_version}");

    let mut sha = String::from("unknown");
    let mut distance = String::new();
    let mut dirty = false;
    let mut tag_name: Option<String> = None;

    if let Some(described) = git(&["describe", "--tags", "--long", "--dirty", "--match", "v*"]) {
        let mut s = described.as_str();
        if let Some(stripped) = s.strip_suffix("-dirty") {
            dirty = true;
            s = stripped;
        }
        // Format: <tag>-<distance>-g<sha>
        if let Some((prefix, g_sha)) = s.rsplit_once("-g")
            && let Some((tag, dist)) = prefix.rsplit_once('-')
            && dist.chars().all(|c| c.is_ascii_digit())
            && !g_sha.is_empty()
        {
            tag_name = Some(tag.to_string());
            distance = dist.to_string();
            sha = g_sha.to_string();
        }
    } else if let Some(short_sha) = git(&["rev-parse", "--short=7", "HEAD"]) {
        sha = short_sha;
        dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some();
    }

    let tag_matches_pkg = tag_name.as_deref() == Some(expected_tag.as_str());
    let channel = if dirty || distance != "0" || !tag_matches_pkg {
        "dev"
    } else if pkg_version.contains("-rc") {
        "rc"
    } else {
        "stable"
    };

    println!("cargo:rustc-env=HEED_BUILD_SHA={sha}");
    println!("cargo:rustc-env=HEED_BUILD_DISTANCE={distance}");
    println!("cargo:rustc-env=HEED_BUILD_DIRTY={dirty}");
    println!("cargo:rustc-env=HEED_BUILD_CHANNEL={channel}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let swift_src = Path::new("apple_afm/heed-afm.swift");
        emit_rerun_if_exists(swift_src);
        if swift_src.is_file()
            && let Ok(out_dir) = std::env::var("OUT_DIR")
        {
            let out_bin = Path::new(&out_dir).join("heed-afm");
            let status = Command::new("swiftc")
                .args(["-O", "-parse-as-library"])
                .arg(swift_src)
                .arg("-o")
                .arg(&out_bin)
                .status();
            if status.is_ok_and(|s| s.success()) {
                println!("cargo:rustc-env=HEED_AFM_HELPER_PATH={}", out_bin.display());
            }
        }
    }
}
