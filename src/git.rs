use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Repo;

pub(crate) fn load_repos(data_dir: &Path, cache_dir: &Path) -> Vec<Repo> {
    let Ok(content) = fs::read_to_string(data_dir.join("repos")) else {
        return Vec::new();
    };
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|url| Repo {
            url: url.to_string(),
            name: repo_name_from_url(url),
            dir: repo_dir(cache_dir, url),
        })
        .collect()
}

pub(crate) fn normalize_url(input: &str) -> Result<String, String> {
    let raw = input.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Err("empty URL".to_string());
    }
    if raw.starts_with("git@")
        || raw.starts_with("ssh://")
        || raw.starts_with("git://")
        || raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("file://")
    {
        return Ok(raw.to_string());
    }
    if raw.contains("://") {
        return Ok(raw.to_string());
    }

    let first = raw.split('/').next().unwrap_or("");
    let slash_count = raw.matches('/').count();
    if !first.contains('.') && slash_count == 1 {
        Ok(format!("https://github.com/{raw}"))
    } else {
        Ok(format!("https://{raw}"))
    }
}

pub(crate) fn repo_name_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/').trim_end_matches(".git");
    let name = trimmed.rsplit(['/', ':']).next().unwrap_or("repo");
    sanitize_name(name)
}

fn sanitize_name(name: &str) -> String {
    let mut clean = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            clean.push(character);
        } else {
            clean.push('-');
        }
    }
    let clean = clean.trim_matches('-');
    if clean.is_empty() {
        "repo".to_string()
    } else {
        clean.to_string()
    }
}

pub(crate) fn repo_dir(cache_dir: &Path, url: &str) -> PathBuf {
    let name = repo_name_from_url(url);
    let hash = hash_url(url);
    cache_dir.join(format!("{name}-{hash:08x}"))
}

fn hash_url(url: &str) -> u32 {
    let mut hash = 0x811c9dc5u32;
    for byte in url.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    hash
}

pub(crate) fn clone_repo(url: &str, dir: &Path) -> Result<(), String> {
    if dir.join(".git").exists() {
        return Ok(());
    }
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|err| err.to_string())?;
    }
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }

    let output = Command::new("git")
        .args(["clone", "--depth", "1", "--quiet", url])
        .arg(dir)
        .output()
        .map_err(|err| format!("failed to run git: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty() {
            "git clone failed".to_string()
        } else {
            message
        })
    }
}

pub(crate) fn current_branch(repo: &Path) -> String {
    let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
    else {
        return "HEAD".to_string();
    };
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if branch.is_empty() {
        "HEAD".to_string()
    } else {
        branch
    }
}
