use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::paths::config_dir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    GitHub,
    GitLab,
    Codeberg,
}

impl Provider {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Codeberg => "Codeberg",
        }
    }

    fn host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
            Self::Codeberg => "codeberg.org",
        }
    }

    fn api_base(self) -> &'static str {
        match self {
            Self::GitHub => "https://api.github.com",
            Self::GitLab => "https://gitlab.com/api/v4",
            Self::Codeberg => "https://codeberg.org/api/v1",
        }
    }

    fn from_host(host: &str) -> Option<Self> {
        match host {
            "github.com" | "www.github.com" => Some(Self::GitHub),
            "gitlab.com" | "www.gitlab.com" => Some(Self::GitLab),
            "codeberg.org" | "www.codeberg.org" => Some(Self::Codeberg),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Codeberg => "codeberg",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "github" => Some(Self::GitHub),
            "gitlab" => Some(Self::GitLab),
            "codeberg" => Some(Self::Codeberg),
            _ => None,
        }
    }

    fn token_envs(self) -> &'static [&'static str] {
        match self {
            Self::GitHub => &["GITHUB_TOKEN", "GH_TOKEN"],
            Self::GitLab => &["GITLAB_TOKEN", "GL_TOKEN"],
            Self::Codeberg => &["CODEBERG_TOKEN", "FORGEJO_TOKEN"],
        }
    }

    fn push_username(self) -> &'static str {
        match self {
            Self::GitHub => "x-access-token",
            Self::GitLab => "oauth2",
            Self::Codeberg => "oauth2",
        }
    }

    pub(crate) fn browser_login_url(self) -> &'static str {
        match self {
            Self::GitHub => {
                "https://github.com/settings/tokens/new?description=gitview&scopes=repo"
            }
            Self::GitLab => {
                "https://gitlab.com/-/user_settings/personal_access_tokens?name=gitview&scopes[]=api&scopes[]=write_repository"
            }
            Self::Codeberg => "https://codeberg.org/user/settings/applications",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoRef {
    pub(crate) provider: Provider,
    pub(crate) owner: String,
    pub(crate) repo: String,
    pub(crate) project: String,
    pub(crate) web_url: String,
}

impl RepoRef {
    pub(crate) fn from_remote(remote: &str) -> Option<Self> {
        let cleaned = remote.trim().trim_end_matches('/');
        let cleaned = cleaned.strip_suffix(".git").unwrap_or(cleaned);
        let (host, path) = split_remote(cleaned)?;
        let provider = Provider::from_host(host)?;
        let path = path.trim_matches('/');
        let (owner, repo) = path.rsplit_once('/')?;
        if owner.is_empty() || repo.is_empty() {
            return None;
        }
        Some(Self {
            provider,
            owner: owner.to_string(),
            repo: repo.to_string(),
            project: path.to_string(),
            web_url: format!("https://{}/{path}", provider.host()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) author: String,
    pub(crate) url: String,
    pub(crate) source: String,
    pub(crate) target: String,
}

pub(crate) fn remote_url(dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if output.status.success() {
        let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !url.is_empty() {
            return Some(url);
        }
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("remote")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let remote = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    if remote.is_empty() {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", &remote])
        .output()
        .ok()?;
    if output.status.success() {
        let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !url.is_empty() {
            return Some(url);
        }
    }
    None
}

pub(crate) fn default_branch(dir: &Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .output();
    if let Ok(output) = output
        && output.status.success()
    {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let branch = branch.trim_start_matches("origin/").to_string();
        if !branch.is_empty() {
            return branch;
        }
    }
    for branch in ["main", "master"] {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{branch}"),
            ])
            .status();
        if matches!(status, Ok(status) if status.success()) {
            return branch.to_string();
        }
    }
    "main".to_string()
}

pub(crate) fn load_token(provider: Provider) -> Option<String> {
    for key in provider.token_envs() {
        if let Some(value) = env::var_os(key) {
            let value = value.to_string_lossy().trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }

    if let Ok(text) = fs::read_to_string(credentials_path()) {
        for line in text.lines() {
            let Some((key, token)) = line.split_once('\t') else {
                continue;
            };
            if Provider::from_key(key.trim()) == Some(provider) {
                let token = token.trim().to_string();
                if !token.is_empty() {
                    return Some(token);
                }
            }
        }
    }

    if provider == Provider::GitHub {
        let output = Command::new("gh").args(["auth", "token"]).output().ok()?;
        if output.status.success() {
            let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    None
}

pub(crate) fn save_token(provider: Provider, token: &str) -> Result<(), String> {
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let path = credentials_path();
    let mut entries = Vec::new();
    if let Ok(text) = fs::read_to_string(&path) {
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('\t')
                && let Some(key) = Provider::from_key(key.trim())
                && key != provider
                && !value.trim().is_empty()
            {
                entries.push((key, value.trim().to_string()));
            }
        }
    }
    entries.push((provider, token.trim().to_string()));
    let mut content = String::new();
    for (provider, token) in entries {
        content.push_str(provider.key());
        content.push('\t');
        content.push_str(&token);
        content.push('\n');
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|err| err.to_string())?;
    file.write_all(content.as_bytes())
        .map_err(|err| err.to_string())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|err| err.to_string())
}

pub(crate) fn account(provider: Provider, token: &str) -> Result<String, String> {
    let value = curl_json(
        provider,
        token,
        "GET",
        &format!("{}/user", provider.api_base()),
        None,
    )?;
    let account = match provider {
        Provider::GitHub | Provider::Codeberg => value.get("login"),
        Provider::GitLab => value.get("username"),
    }
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_string();
    if account.is_empty() {
        Err("authentication failed".to_string())
    } else {
        Ok(account)
    }
}

pub(crate) fn list_pull_requests(repo: &RepoRef, token: &str) -> Result<Vec<PullRequest>, String> {
    let url = match repo.provider {
        Provider::GitHub => format!(
            "{}/repos/{}/{}/pulls?state=open&per_page=50",
            repo.provider.api_base(),
            repo.owner,
            repo.repo
        ),
        Provider::GitLab => format!(
            "{}/projects/{}/merge_requests?state=opened&per_page=50",
            repo.provider.api_base(),
            encode_component(&repo.project)
        ),
        Provider::Codeberg => format!(
            "{}/repos/{}/{}/pulls?state=open&limit=50",
            repo.provider.api_base(),
            repo.owner,
            repo.repo
        ),
    };
    let value = curl_json(repo.provider, token, "GET", &url, None)?;
    let values = value.as_array().ok_or("unexpected response")?;
    Ok(values
        .iter()
        .map(|value| parse_pull_request(repo.provider, value))
        .collect())
}

pub(crate) fn create_pull_request(
    repo: &RepoRef,
    token: &str,
    title: &str,
    head: &str,
    base: &str,
) -> Result<PullRequest, String> {
    let (url, body) = match repo.provider {
        Provider::GitHub => (
            format!(
                "{}/repos/{}/{}/pulls",
                repo.provider.api_base(),
                repo.owner,
                repo.repo
            ),
            json!({"title": title, "head": head, "base": base}),
        ),
        Provider::GitLab => (
            format!(
                "{}/projects/{}/merge_requests",
                repo.provider.api_base(),
                encode_component(&repo.project)
            ),
            json!({"title": title, "source_branch": head, "target_branch": base}),
        ),
        Provider::Codeberg => (
            format!(
                "{}/repos/{}/{}/pulls",
                repo.provider.api_base(),
                repo.owner,
                repo.repo
            ),
            json!({"title": title, "head": head, "base": base}),
        ),
    };
    let value = curl_json(repo.provider, token, "POST", &url, Some(&body))?;
    let pull = parse_pull_request(repo.provider, &value);
    if pull.url.is_empty() {
        Err("pull request created but response was not understood".to_string())
    } else {
        Ok(pull)
    }
}

pub(crate) fn push_branch(
    dir: &Path,
    branch: &str,
    token: Option<&str>,
    provider: Provider,
) -> Result<(), String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    if let Some(token) = token {
        let helper = format!(
            "!f() {{ echo username={}; echo password=$GITVIEW_TOKEN; }}; f",
            provider.push_username()
        );
        command
            .arg("-c")
            .arg(format!("credential.helper={helper}"))
            .env("GITVIEW_TOKEN", token);
    }
    let output = command
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["push", "-u", "origin", branch])
        .output()
        .map_err(|err| format!("failed to run git: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty() {
            "git push failed".to_string()
        } else {
            message
        })
    }
}

fn credentials_path() -> PathBuf {
    config_dir().join("credentials")
}

fn split_remote(remote: &str) -> Option<(&str, &str)> {
    if let Some(rest) = remote.strip_prefix("git@") {
        return rest.split_once(':');
    }
    if let Some(rest) = remote.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map(|(_, rest)| rest).unwrap_or(rest);
        return rest.split_once('/');
    }
    if let Some((_, rest)) = remote.split_once("://") {
        let rest = rest.split_once('@').map(|(_, rest)| rest).unwrap_or(rest);
        return rest.split_once('/');
    }
    None
}

fn curl_json(
    provider: Provider,
    token: &str,
    method: &str,
    url: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    let mut command = Command::new("curl");
    command
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--max-time",
            "25",
            "--request",
            method,
            "--header",
            "User-Agent: gitview",
        ])
        .arg("--header");
    match provider {
        Provider::GitHub => {
            command
                .arg(format!("Authorization: Bearer {token}"))
                .arg("--header")
                .arg("Accept: application/vnd.github+json");
        }
        Provider::GitLab => {
            command.arg(format!("PRIVATE-TOKEN: {token}"));
        }
        Provider::Codeberg => {
            command.arg(format!("Authorization: token {token}"));
        }
    }
    if let Some(body) = body {
        command
            .arg("--header")
            .arg("Content-Type: application/json")
            .arg("--data-binary")
            .arg(body.to_string());
    }
    command.arg(url);

    let output = command
        .output()
        .map_err(|err| format!("failed to run curl: {err}"))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            "request failed".to_string()
        } else {
            message
        });
    }
    if output.stdout.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&output.stdout).map_err(|err| format!("bad response: {err}"))
}

fn parse_pull_request(provider: Provider, value: &Value) -> PullRequest {
    let (number, author, source, target) = match provider {
        Provider::GitHub => (
            value.get("number").and_then(Value::as_u64).unwrap_or(0),
            text(value, &["user", "login"]),
            text(value, &["head", "ref"]),
            text(value, &["base", "ref"]),
        ),
        Provider::GitLab => (
            value.get("iid").and_then(Value::as_u64).unwrap_or(0),
            text(value, &["author", "username"]),
            text(value, &["source_branch"]),
            text(value, &["target_branch"]),
        ),
        Provider::Codeberg => (
            value.get("number").and_then(Value::as_u64).unwrap_or(0),
            text(value, &["user", "login"]),
            text(value, &["head", "ref"]),
            text(value, &["base", "ref"]),
        ),
    };
    let html_url = text(value, &["html_url"]);
    let url = if html_url.is_empty() {
        text(value, &["web_url"])
    } else {
        html_url
    };
    PullRequest {
        number,
        title: text(value, &["title"]),
        author,
        url,
        source,
        target,
    }
}

fn text(value: &Value, path: &[&str]) -> String {
    let mut current = value;
    for key in path {
        current = &current[key];
    }
    current.as_str().unwrap_or("").to_string()
}

fn encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_remotes() {
        let repo = RepoRef::from_remote("https://github.com/owner/repo.git").unwrap();
        assert_eq!(repo.provider, Provider::GitHub);
        assert_eq!(repo.owner, "owner");
        assert_eq!(repo.repo, "repo");
        assert_eq!(repo.project, "owner/repo");
        assert_eq!(repo.web_url, "https://github.com/owner/repo");
    }

    #[test]
    fn parses_ssh_and_git_remotes() {
        let repo = RepoRef::from_remote("git@gitlab.com:group/sub/repo.git").unwrap();
        assert_eq!(repo.provider, Provider::GitLab);
        assert_eq!(repo.owner, "group/sub");
        assert_eq!(repo.repo, "repo");
        assert_eq!(repo.project, "group/sub/repo");

        let repo = RepoRef::from_remote("ssh://git@codeberg.org/owner/repo.git").unwrap();
        assert_eq!(repo.provider, Provider::Codeberg);
        assert_eq!(repo.owner, "owner");
        assert_eq!(repo.repo, "repo");
    }

    #[test]
    fn rejects_unsupported_remotes() {
        assert_eq!(RepoRef::from_remote("file:///tmp/repo"), None);
        assert_eq!(RepoRef::from_remote("https://example.com/owner/repo"), None);
        assert_eq!(RepoRef::from_remote("https://github.com/owner"), None);
    }

    #[test]
    fn encodes_gitlab_projects() {
        assert_eq!(encode_component("group/sub/repo"), "group%2Fsub%2Frepo");
        assert_eq!(encode_component("owner/repo"), "owner%2Frepo");
    }

    #[test]
    fn exposes_browser_login_urls() {
        assert!(
            Provider::GitHub
                .browser_login_url()
                .starts_with("https://github.com/settings/tokens")
        );
        assert!(
            Provider::GitLab
                .browser_login_url()
                .starts_with("https://gitlab.com/-/user_settings/personal_access_tokens")
        );
        assert!(
            Provider::Codeberg
                .browser_login_url()
                .starts_with("https://codeberg.org/user/settings/applications")
        );
    }

    #[test]
    fn pushes_branch_to_remote() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("gitview-push-{}-{stamp}", std::process::id()));
        let remote = root.join("remote.git");
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();

        let status = Command::new("git")
            .args(["init", "--bare"])
            .arg(&remote)
            .output()
            .unwrap();
        assert!(status.status.success());
        let status = Command::new("git")
            .args(["init", "-b", "main"])
            .arg(&work)
            .output()
            .unwrap();
        assert!(status.status.success());
        fs::write(work.join("README.md"), "test\n").unwrap();
        for args in [
            vec!["add", "."],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "init",
            ],
            vec!["remote", "add", "origin"],
        ] {
            let mut command = Command::new("git");
            command.arg("-C").arg(&work).args(&args);
            if args.first() == Some(&"remote") {
                command.arg(&remote);
            }
            assert!(command.output().unwrap().status.success());
        }

        push_branch(&work, "main", None, Provider::GitHub).unwrap();
        let status = Command::new("git")
            .arg("-C")
            .arg(&remote)
            .args(["rev-parse", "--verify", "refs/heads/main"])
            .output()
            .unwrap();
        assert!(status.status.success());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn parses_pull_requests() {
        let github = json!({
            "number": 12,
            "title": "Add SCM",
            "user": {"login": "homu-sys"},
            "html_url": "https://github.com/homu-sys/gitview/pull/12",
            "head": {"ref": "feature"},
            "base": {"ref": "master"}
        });
        let pull = parse_pull_request(Provider::GitHub, &github);
        assert_eq!(pull.number, 12);
        assert_eq!(pull.title, "Add SCM");
        assert_eq!(pull.author, "homu-sys");
        assert_eq!(pull.source, "feature");
        assert_eq!(pull.target, "master");

        let gitlab = json!({
            "iid": 7,
            "title": "Merge me",
            "author": {"username": "alice"},
            "web_url": "https://gitlab.com/group/repo/-/merge_requests/7",
            "source_branch": "topic",
            "target_branch": "main"
        });
        let pull = parse_pull_request(Provider::GitLab, &gitlab);
        assert_eq!(pull.number, 7);
        assert_eq!(pull.author, "alice");
        assert_eq!(pull.url, "https://gitlab.com/group/repo/-/merge_requests/7");
    }
}
