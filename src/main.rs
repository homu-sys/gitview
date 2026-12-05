mod git;
mod paths;
mod scm;
mod theme;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Padding, Paragraph};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};
use tui_markdown::{AlertKind, Options, StyleSheet};

use crate::git::{
    clone_repo, current_branch, load_repos, normalize_url, repo_dir, repo_name_from_url,
};
use crate::paths::{cache_dir, data_dir};
use crate::scm::{PullRequest, RepoRef};
use crate::theme::Theme;

const MAX_PREVIEW: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Repos,
    Repo,
    Scm,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Add,
    Login,
    PrTitle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Tree,
    Preview,
}

pub(crate) struct Repo {
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
}

struct TreeEntry {
    path: PathBuf,
    label: String,
    rel: String,
    prefix: String,
    icon: &'static str,
    icon_color: Color,
    is_dir: bool,
}

struct ScmState {
    repo: RepoRef,
    remote: String,
    token: Option<String>,
    account: Option<String>,
    prs: Vec<PullRequest>,
    selected_pr: usize,
    base: String,
    error: Option<String>,
}

struct App {
    picker: Picker,
    theme: Theme,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    repos: Vec<Repo>,
    selected_repo: usize,
    current_repo: Option<usize>,
    branch: String,
    tree: Vec<TreeEntry>,
    selected_tree: usize,
    focus: Focus,
    markdown: Option<String>,
    text: Option<String>,
    image: Option<StatefulProtocol>,
    preview_error: Option<String>,
    preview_scroll: u16,
    screen: Screen,
    mode: Mode,
    input: String,
    message: Option<String>,
    scm: Option<ScmState>,
}

impl App {
    fn new(picker: Picker, theme: Theme) -> Self {
        let data_dir = data_dir();
        let cache_dir = cache_dir();
        let repos = load_repos(&data_dir, &cache_dir);
        Self {
            picker,
            theme,
            data_dir,
            cache_dir,
            repos,
            selected_repo: 0,
            current_repo: None,
            branch: String::new(),
            tree: Vec::new(),
            selected_tree: 0,
            focus: Focus::Tree,
            markdown: None,
            text: None,
            image: None,
            preview_error: None,
            preview_scroll: 0,
            screen: Screen::Repos,
            mode: Mode::Normal,
            input: String::new(),
            message: None,
            scm: None,
        }
    }

    fn start_add(&mut self) {
        self.mode = Mode::Add;
        self.input.clear();
    }

    fn add_url(&mut self, input: &str) {
        self.mode = Mode::Normal;
        self.input.clear();

        let url = match normalize_url(input) {
            Ok(url) => url,
            Err(err) => {
                self.message = Some(err);
                return;
            }
        };
        if self.repos.iter().any(|repo| repo.url == url) {
            self.message = Some("repository already added".to_string());
            return;
        }

        let name = repo_name_from_url(&url);
        let dir = repo_dir(&self.cache_dir, &url);
        let repo = Repo {
            url: url.clone(),
            name,
            dir: dir.clone(),
        };

        if let Err(err) = clone_repo(&url, &dir) {
            self.message = Some(format!("clone failed: {err}"));
            return;
        }

        self.repos.push(repo);
        self.selected_repo = self.repos.len() - 1;
        self.save_repos();
        self.open_repo(self.selected_repo);
    }

    fn save_repos(&mut self) {
        if let Err(err) = fs::create_dir_all(&self.data_dir) {
            self.message = Some(format!("could not create data dir: {err}"));
            return;
        }
        let content = self
            .repos
            .iter()
            .map(|repo| repo.url.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(err) = fs::write(self.data_dir.join("repos"), format!("{content}\n")) {
            self.message = Some(format!("could not save repo list: {err}"));
        }
    }

    fn open_selected_repo(&mut self) {
        self.open_repo(self.selected_repo);
    }

    fn open_repo(&mut self, index: usize) {
        let Some(repo) = self.repos.get(index) else {
            return;
        };
        let url = repo.url.clone();
        let dir = repo.dir.clone();

        if !dir.join(".git").exists() {
            self.message = Some(format!("cloning {url}"));
            if let Err(err) = clone_repo(&url, &dir) {
                self.message = Some(format!("clone failed: {err}"));
                return;
            }
        }

        self.current_repo = Some(index);
        self.branch = current_branch(&dir);
        let theme = self.theme;
        self.tree = build_tree(&dir, &theme);
        self.selected_tree = initial_tree_index(&self.tree);
        self.focus = Focus::Tree;
        self.screen = Screen::Repo;
        self.scm = None;
        self.load_preview();
    }

    fn close_repo(&mut self) {
        self.screen = Screen::Repos;
        self.current_repo = None;
        self.tree.clear();
        self.selected_tree = 0;
        self.markdown = None;
        self.text = None;
        self.image = None;
        self.preview_error = None;
        self.preview_scroll = 0;
        self.message = None;
    }

    fn open_scm(&mut self) {
        let Some(repo) = self.current_repo() else {
            return;
        };
        let dir = repo.dir.clone();
        let Some(remote) = scm::remote_url(&dir) else {
            self.message = Some("no git remote found".to_string());
            return;
        };
        let Some(repo_ref) = RepoRef::from_remote(&remote) else {
            self.message = Some("unsupported SCM remote".to_string());
            return;
        };
        let mut state = ScmState {
            token: scm::load_token(repo_ref.provider),
            repo: repo_ref,
            remote,
            account: None,
            prs: Vec::new(),
            selected_pr: 0,
            base: scm::default_branch(&dir),
            error: None,
        };
        load_scm_data(&mut state);
        self.scm = Some(state);
        self.screen = Screen::Scm;
        self.message = None;
    }

    fn close_scm(&mut self) {
        self.screen = Screen::Repo;
        self.scm = None;
        self.message = None;
    }

    fn refresh_scm(&mut self) {
        if let Some(state) = self.scm.as_mut() {
            load_scm_data(state);
        }
    }

    fn start_scm_login(&mut self) {
        self.mode = Mode::Login;
        self.input.clear();
        self.message = Some("paste a personal access token".to_string());
    }

    fn start_browser_login(&mut self) {
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        let provider = state.repo.provider;
        self.mode = Mode::Login;
        self.input.clear();
        self.message = match open_browser(provider.browser_login_url()) {
            Ok(()) => Some(format!(
                "opened {} in browser; paste the token here",
                provider.label()
            )),
            Err(err) => Some(format!("could not open browser: {err}")),
        };
    }

    fn submit_scm_login(&mut self) {
        let token = self.input.trim().to_string();
        self.mode = Mode::Normal;
        self.input.clear();
        if token.is_empty() {
            self.message = Some("token required".to_string());
            return;
        }
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        let provider = state.repo.provider;
        match scm::account(provider, &token) {
            Ok(account) => {
                if let Err(err) = scm::save_token(provider, &token) {
                    self.message = Some(format!("could not save token: {err}"));
                    return;
                }
                if let Some(state) = self.scm.as_mut() {
                    state.token = Some(token);
                    state.account = Some(account);
                    state.error = None;
                }
                self.refresh_scm();
                self.message = Some(format!("logged in to {}", provider.label()));
            }
            Err(err) => self.message = Some(err),
        }
    }

    fn push_scm(&mut self) {
        let Some(repo) = self.current_repo() else {
            return;
        };
        let dir = repo.dir.clone();
        let branch = self.branch.clone();
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        let provider = state.repo.provider;
        let token = state.token.clone();
        match scm::push_branch(&dir, &branch, token.as_deref(), provider) {
            Ok(()) => self.message = Some(format!("pushed {branch} to origin")),
            Err(err) => self.message = Some(format!("push failed: {err}")),
        }
    }

    fn start_pull_request(&mut self) {
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        if state.token.is_none() {
            self.message = Some("login first with l or b".to_string());
            return;
        }
        if self.branch == state.base {
            self.message = Some(format!(
                "create a branch before opening a PR from {}",
                state.base
            ));
            return;
        }
        self.mode = Mode::PrTitle;
        self.input.clear();
    }

    fn submit_pull_request(&mut self) {
        let title = self.input.trim().to_string();
        self.mode = Mode::Normal;
        self.input.clear();
        if title.is_empty() {
            self.message = Some("PR title required".to_string());
            return;
        }
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        let Some(token) = state.token.clone() else {
            self.message = Some("login first with l or b".to_string());
            return;
        };
        let repo = state.repo.clone();
        let base = state.base.clone();
        let branch = self.branch.clone();
        match scm::create_pull_request(&repo, &token, &title, &branch, &base) {
            Ok(pull) => {
                if let Some(state) = self.scm.as_mut() {
                    state.prs.insert(0, pull);
                    state.selected_pr = 0;
                    state.error = None;
                }
                self.message = Some("pull request created".to_string());
            }
            Err(err) => self.message = Some(err),
        }
    }

    fn open_selected_pull_request(&mut self) {
        let Some(state) = self.scm.as_ref() else {
            return;
        };
        let Some(pull) = state.prs.get(state.selected_pr) else {
            return;
        };
        if pull.url.is_empty() {
            return;
        }
        match open_browser(&pull.url) {
            Ok(()) => self.message = Some("opened pull request".to_string()),
            Err(err) => self.message = Some(format!("could not open browser: {err}")),
        }
    }

    fn next_pr(&mut self) {
        if let Some(state) = self.scm.as_mut()
            && !state.prs.is_empty()
        {
            state.selected_pr = (state.selected_pr + 1) % state.prs.len();
        }
    }

    fn prev_pr(&mut self) {
        if let Some(state) = self.scm.as_mut()
            && !state.prs.is_empty()
        {
            state.selected_pr = state
                .selected_pr
                .checked_sub(1)
                .unwrap_or(state.prs.len() - 1);
        }
    }

    fn pr_top(&mut self) {
        if let Some(state) = self.scm.as_mut() {
            state.selected_pr = 0;
        }
    }

    fn pr_bottom(&mut self) {
        if let Some(state) = self.scm.as_mut() {
            state.selected_pr = state.prs.len().saturating_sub(1);
        }
    }

    fn next_repo(&mut self) {
        if !self.repos.is_empty() {
            self.selected_repo = (self.selected_repo + 1) % self.repos.len();
        }
    }

    fn prev_repo(&mut self) {
        if !self.repos.is_empty() {
            self.selected_repo = self
                .selected_repo
                .checked_sub(1)
                .unwrap_or(self.repos.len() - 1);
        }
    }

    fn next_tree(&mut self) {
        if !self.tree.is_empty() {
            self.selected_tree = (self.selected_tree + 1) % self.tree.len();
            self.load_preview();
        }
    }

    fn prev_tree(&mut self) {
        if !self.tree.is_empty() {
            self.selected_tree = self
                .selected_tree
                .checked_sub(1)
                .unwrap_or(self.tree.len() - 1);
            self.load_preview();
        }
    }

    fn tree_top(&mut self) {
        self.selected_tree = 0;
        self.load_preview();
    }

    fn tree_bottom(&mut self) {
        self.selected_tree = self.tree.len().saturating_sub(1);
        self.load_preview();
    }

    fn scroll_preview_down(&mut self) {
        let max = self.preview_line_count().saturating_sub(1) as u16;
        self.preview_scroll = self.preview_scroll.saturating_add(1).min(max);
    }

    fn scroll_preview_up(&mut self) {
        self.preview_scroll = self.preview_scroll.saturating_sub(1);
    }

    fn preview_top(&mut self) {
        self.preview_scroll = 0;
    }

    fn preview_bottom(&mut self) {
        self.preview_scroll = self.preview_line_count().saturating_sub(1) as u16;
    }

    fn preview_line_count(&self) -> usize {
        if let Some(markdown) = &self.markdown {
            tui_markdown::from_str(markdown).lines.len()
        } else if let Some(text) = &self.text {
            text.lines().count()
        } else {
            0
        }
    }

    fn load_preview(&mut self) {
        self.markdown = None;
        self.text = None;
        self.image = None;
        self.preview_error = None;
        self.preview_scroll = 0;

        let Some(entry) = self.tree.get(self.selected_tree) else {
            return;
        };
        if entry.is_dir {
            self.preview_error = Some(format!("{}/", entry.rel));
            return;
        }

        let path = entry.path.clone();
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if is_image_extension(&extension) {
            let decoded = image::ImageReader::open(&path)
                .map_err(|err| err.to_string())
                .and_then(|reader| reader.decode().map_err(|err| err.to_string()));
            match decoded {
                Ok(image) => {
                    let protocol = self.picker.new_resize_protocol(image);
                    self.image = Some(protocol);
                }
                Err(err) => self.preview_error = Some(err),
            }
            return;
        }

        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => {
                self.preview_error = Some(err.to_string());
                return;
            }
        };
        if metadata.len() > MAX_PREVIEW {
            self.preview_error = Some(format!("file too large: {} bytes", metadata.len()));
            return;
        }

        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.preview_error = Some(err.to_string());
                return;
            }
        };
        if bytes.contains(&0) {
            self.preview_error = Some("binary file".to_string());
            return;
        }

        let content = String::from_utf8_lossy(&bytes).to_string();
        if is_markdown_extension(&extension) || file_name.starts_with("readme") {
            self.markdown = Some(content);
        } else {
            self.text = Some(content);
        }
    }

    fn current_repo(&self) -> Option<&Repo> {
        self.current_repo.and_then(|index| self.repos.get(index))
    }

    fn selected_entry(&self) -> Option<&TreeEntry> {
        self.tree.get(self.selected_tree)
    }
}

fn open_browser(url: &str) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn load_scm_data(state: &mut ScmState) {
    state.error = None;
    let Some(token) = state.token.clone() else {
        state.account = None;
        state.prs.clear();
        state.selected_pr = 0;
        return;
    };
    match scm::account(state.repo.provider, &token) {
        Ok(account) => state.account = Some(account),
        Err(err) => {
            state.account = None;
            state.error = Some(err);
            return;
        }
    }
    match scm::list_pull_requests(&state.repo, &token) {
        Ok(prs) => {
            state.prs = prs;
            state.selected_pr = 0;
        }
        Err(err) => state.error = Some(err),
    }
}

fn main() -> io::Result<()> {
    ratatui::run(|terminal| {
        let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
        let theme = Theme::detect();
        let mut app = App::new(picker, theme);

        loop {
            terminal.draw(|frame| draw(frame, &mut app))?;

            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if handle_key(&mut app, &key) {
                        break Ok(());
                    }
                }
                Event::Paste(text)
                    if matches!(app.mode, Mode::Add | Mode::Login | Mode::PrTitle) =>
                {
                    app.input.push_str(&text);
                }
                _ => {}
            }
        }
    })
}

fn handle_key(app: &mut App, key: &KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }

    if app.mode != Mode::Normal {
        match key.code {
            KeyCode::Esc => {
                app.mode = Mode::Normal;
                app.input.clear();
                app.message = None;
            }
            KeyCode::Enter => match app.mode {
                Mode::Add => {
                    let input = app.input.clone();
                    app.add_url(&input);
                }
                Mode::Login => app.submit_scm_login(),
                Mode::PrTitle => app.submit_pull_request(),
                Mode::Normal => {}
            },
            KeyCode::Backspace => {
                app.input.pop();
            }
            KeyCode::Char(character)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                app.input.push(character);
            }
            _ => {}
        }
        return false;
    }

    if key.code == KeyCode::Char('q') {
        return true;
    }

    match app.screen {
        Screen::Repos => match key.code {
            KeyCode::Char('a') => app.start_add(),
            KeyCode::Enter => app.open_selected_repo(),
            KeyCode::Down | KeyCode::Char('j') => app.next_repo(),
            KeyCode::Up | KeyCode::Char('k') => app.prev_repo(),
            KeyCode::Home | KeyCode::Char('g') => app.selected_repo = 0,
            KeyCode::End | KeyCode::Char('G') => {
                app.selected_repo = app.repos.len().saturating_sub(1);
            }
            _ => {}
        },
        Screen::Repo => match key.code {
            KeyCode::Esc => app.close_repo(),
            KeyCode::Char('s') => app.open_scm(),
            KeyCode::Tab => {
                app.focus = match app.focus {
                    Focus::Tree => Focus::Preview,
                    Focus::Preview => Focus::Tree,
                };
            }
            KeyCode::Enter if app.focus == Focus::Tree => app.focus = Focus::Preview,
            KeyCode::Down | KeyCode::Char('j') => match app.focus {
                Focus::Tree => app.next_tree(),
                Focus::Preview => app.scroll_preview_down(),
            },
            KeyCode::Up | KeyCode::Char('k') => match app.focus {
                Focus::Tree => app.prev_tree(),
                Focus::Preview => app.scroll_preview_up(),
            },
            KeyCode::Home | KeyCode::Char('g') => match app.focus {
                Focus::Tree => app.tree_top(),
                Focus::Preview => app.preview_top(),
            },
            KeyCode::End | KeyCode::Char('G') => match app.focus {
                Focus::Tree => app.tree_bottom(),
                Focus::Preview => app.preview_bottom(),
            },
            _ => {}
        },
        Screen::Scm => match key.code {
            KeyCode::Esc => app.close_scm(),
            KeyCode::Char('l') => app.start_scm_login(),
            KeyCode::Char('b') => app.start_browser_login(),
            KeyCode::Char('u') => app.push_scm(),
            KeyCode::Char('n') => app.start_pull_request(),
            KeyCode::Char('o') => app.open_selected_pull_request(),
            KeyCode::Char('r') => app.refresh_scm(),
            KeyCode::Down | KeyCode::Char('j') => app.next_pr(),
            KeyCode::Up | KeyCode::Char('k') => app.prev_pr(),
            KeyCode::Home | KeyCode::Char('g') => app.pr_top(),
            KeyCode::End | KeyCode::Char('G') => app.pr_bottom(),
            _ => {}
        },
    }
    false
}

fn draw(frame: &mut Frame, app: &mut App) {
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(frame.area());

    let theme = app.theme;

    let header = match app.screen {
        Screen::Repos => Line::from(vec![
            Span::styled(
                " gitview ",
                Style::default()
                    .bg(theme.accent)
                    .fg(theme.on_accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!("{} repos", app.repos.len()),
                Style::default().fg(theme.muted),
            ),
            Span::raw("  "),
            Span::styled(
                protocol_name(app.picker.protocol_type()),
                Style::default().fg(theme.accent),
            ),
        ]),
        Screen::Repo => {
            let repo_name = app
                .current_repo()
                .map(|repo| repo.name.as_str())
                .unwrap_or("repo");
            let path = app
                .selected_entry()
                .map(|entry| entry.rel.as_str())
                .unwrap_or("");
            Line::from(vec![
                Span::styled(
                    " gitview ",
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.on_accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    repo_name,
                    Style::default()
                        .fg(theme.text_bright)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(" ", Style::default().fg(theme.accent)),
                Span::styled(app.branch.as_str(), Style::default().fg(theme.code)),
                Span::raw("  "),
                Span::styled(path, Style::default().fg(theme.muted)),
            ])
        }
        Screen::Scm => {
            let provider = app
                .scm
                .as_ref()
                .map(|state| state.repo.provider.label())
                .unwrap_or("SCM");
            let project = app
                .scm
                .as_ref()
                .map(|state| state.repo.project.as_str())
                .unwrap_or("");
            let account = app
                .scm
                .as_ref()
                .and_then(|state| state.account.as_deref())
                .unwrap_or("not logged in");
            Line::from(vec![
                Span::styled(
                    " gitview ",
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.on_accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    provider,
                    Style::default()
                        .fg(theme.text_bright)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(project, Style::default().fg(theme.muted)),
                Span::raw("  "),
                Span::styled(account, Style::default().fg(theme.accent)),
            ])
        }
    };
    frame.render_widget(Paragraph::new(header), chunks[0]);

    match app.screen {
        Screen::Repos => draw_repos(frame, app, chunks[1]),
        Screen::Repo => draw_repo(frame, app, chunks[1]),
        Screen::Scm => draw_scm(frame, app, chunks[1]),
    }

    let footer = if app.mode != Mode::Normal {
        let (label, shown) = match app.mode {
            Mode::Add => ("URL", app.input.clone()),
            Mode::Login => ("Token", "•".repeat(app.input.chars().count())),
            Mode::PrTitle => ("PR title", app.input.clone()),
            Mode::Normal => ("", String::new()),
        };
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(
                label,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(shown, Style::default().fg(theme.text_bright)),
            Span::styled("_", Style::default().fg(theme.accent)),
        ];
        if let Some(message) = &app.message {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                message.clone(),
                Style::default().fg(theme.muted),
            ));
        }
        Line::from(spans)
    } else if let Some(message) = &app.message {
        Line::from(vec![
            Span::raw(" "),
            Span::styled(message.clone(), Style::default().fg(theme.warning)),
        ])
    } else {
        match app.screen {
            Screen::Repos => footer_hints(
                theme,
                &[
                    ("q", "quit"),
                    ("a", "add"),
                    ("enter", "open"),
                    ("j/k", "move"),
                ],
            ),
            Screen::Repo => match app.focus {
                Focus::Tree => footer_hints(
                    theme,
                    &[
                        ("q", "quit"),
                        ("j/k", "tree"),
                        ("enter", "read"),
                        ("tab", "content"),
                        ("s", "scm"),
                        ("esc", "repos"),
                    ],
                ),
                Focus::Preview => footer_hints(
                    theme,
                    &[
                        ("q", "quit"),
                        ("j/k", "scroll"),
                        ("g/G", "top/bottom"),
                        ("tab", "tree"),
                        ("s", "scm"),
                        ("esc", "repos"),
                    ],
                ),
            },
            Screen::Scm => footer_hints(
                theme,
                &[
                    ("q", "quit"),
                    ("l", "token"),
                    ("b", "browser"),
                    ("u", "push"),
                    ("n", "new PR"),
                    ("o", "open"),
                    ("r", "refresh"),
                    ("esc", "repo"),
                ],
            ),
        }
    };
    frame.render_widget(Paragraph::new(footer), chunks[2]);
}

fn footer_hints(theme: Theme, hints: &[(&'static str, &'static str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (index, (key, label)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(
            *key,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(*label, Style::default().fg(theme.muted)));
    }
    Line::from(spans)
}

fn panel(theme: Theme, title: Line<'static>, focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused {
            theme.accent
        } else {
            theme.accent_dim
        }))
        .title(title)
        .padding(Padding::horizontal(1))
}

fn draw_scm(frame: &mut Frame, app: &App, area: Rect) {
    let Some(state) = &app.scm else {
        return;
    };
    let theme = app.theme;
    let chunks = Layout::vertical([Constraint::Length(8), Constraint::Min(0)]).split(area);

    let account = state.account.as_deref().unwrap_or("not logged in");
    let auth = if state.token.is_some() {
        "token ready"
    } else {
        "login required"
    };
    let mut info = vec![
        Line::from(vec![
            Span::styled(" provider  ", Style::default().fg(theme.muted)),
            Span::styled(
                state.repo.provider.label(),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled("account  ", Style::default().fg(theme.muted)),
            Span::styled(account, Style::default().fg(theme.text_bright)),
        ]),
        Line::from(vec![
            Span::styled(" repo      ", Style::default().fg(theme.muted)),
            Span::styled(state.repo.project.as_str(), Style::default().fg(theme.text)),
        ]),
        Line::from(vec![
            Span::styled(" branch    ", Style::default().fg(theme.muted)),
            Span::styled(app.branch.as_str(), Style::default().fg(theme.code)),
            Span::styled("  ->  ", Style::default().fg(theme.accent_dim)),
            Span::styled(state.base.as_str(), Style::default().fg(theme.text)),
        ]),
        Line::from(vec![
            Span::styled(" auth      ", Style::default().fg(theme.muted)),
            Span::styled(auth, Style::default().fg(theme.markdown)),
        ]),
        Line::from(vec![
            Span::styled(" remote    ", Style::default().fg(theme.muted)),
            Span::styled(state.remote.as_str(), Style::default().fg(theme.muted)),
        ]),
    ];
    if let Some(error) = &state.error {
        info.push(Line::from(vec![
            Span::styled(" error     ", Style::default().fg(theme.warning)),
            Span::styled(error.as_str(), Style::default().fg(theme.warning)),
        ]));
    }
    let info_block = panel(
        theme,
        Line::from(vec![
            Span::raw(" "),
            Span::styled("", Style::default().fg(theme.accent)),
            Span::raw(" Source Control "),
        ]),
        true,
    );
    frame.render_widget(Paragraph::new(info).block(info_block), chunks[0]);

    let title = Line::from(vec![
        Span::raw(" "),
        Span::styled("", Style::default().fg(theme.accent)),
        Span::raw(format!(" Pull Requests ({}) ", state.prs.len())),
    ]);
    let block = panel(theme, title, false);
    let inner = block.inner(chunks[1]);
    frame.render_widget(block, chunks[1]);

    if state.prs.is_empty() {
        let message = if state.token.is_none() {
            "Log in with l to load pull requests."
        } else {
            "No open pull requests. Press n to create one."
        };
        frame.render_widget(
            Paragraph::new(message).style(Style::default().fg(theme.muted)),
            inner,
        );
        return;
    }

    let items: Vec<ListItem> = state
        .prs
        .iter()
        .map(|pull| {
            let line = Line::from(vec![
                Span::styled(
                    format!("#{} ", pull.number),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(pull.title.as_str(), Style::default().fg(theme.text_bright)),
                Span::raw("  "),
                Span::styled(
                    format!("@{}", pull.author),
                    Style::default().fg(theme.muted),
                ),
                Span::raw("  "),
                Span::styled(
                    format!("{} -> {}", pull.source, pull.target),
                    Style::default().fg(theme.accent_dim),
                ),
            ]);
            ListItem::new(line)
        })
        .collect();

    let list = List::new(items).highlight_symbol("▌ ").highlight_style(
        Style::default()
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD),
    );
    let mut list_state = ListState::default().with_selected(Some(state.selected_pr));
    frame.render_stateful_widget(list, inner, &mut list_state);
}

fn draw_repos(frame: &mut Frame, app: &App, area: Rect) {
    let theme = app.theme;
    let block = panel(
        theme,
        Line::from(vec![
            Span::raw(" "),
            Span::styled("", Style::default().fg(theme.accent)),
            Span::raw(" Repositories "),
        ]),
        false,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if app.repos.is_empty() {
        frame.render_widget(
            Paragraph::new("No repositories yet. Press a to add one.")
                .style(Style::default().fg(theme.muted)),
            inner,
        );
        return;
    }

    let items: Vec<ListItem> = app
        .repos
        .iter()
        .map(|repo| {
            let cloned = repo.dir.join(".git").exists();
            let line = Line::from(vec![
                Span::styled(
                    if cloned { "●" } else { "○" },
                    Style::default().fg(if cloned { theme.code } else { theme.config }),
                ),
                Span::raw("  "),
                Span::styled(
                    repo.name.as_str(),
                    Style::default()
                        .fg(theme.text_bright)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(repo.url.as_str(), Style::default().fg(theme.muted)),
                Span::styled(
                    if cloned { "" } else { "  not cloned" },
                    Style::default().fg(theme.config),
                ),
            ]);
            ListItem::new(line)
        })
        .collect();

    let list = List::new(items).highlight_symbol("▌ ").highlight_style(
        Style::default()
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD),
    );
    let mut state = ListState::default().with_selected(Some(app.selected_repo));
    frame.render_stateful_widget(list, inner, &mut state);
}

fn draw_repo(frame: &mut Frame, app: &mut App, area: Rect) {
    let chunks =
        Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)]).split(area);
    draw_tree(frame, app, chunks[0]);
    draw_preview(frame, app, chunks[1]);
}

fn draw_tree(frame: &mut Frame, app: &App, area: Rect) {
    let theme = app.theme;
    let focused = app.focus == Focus::Tree;
    let block = panel(
        theme,
        Line::from(vec![
            Span::raw(" "),
            Span::styled("", Style::default().fg(theme.folder)),
            Span::raw(" Files "),
        ]),
        focused,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if app.tree.is_empty() {
        frame.render_widget(
            Paragraph::new("Empty repository.").style(Style::default().fg(theme.muted)),
            inner,
        );
        return;
    }

    let items: Vec<ListItem> = app
        .tree
        .iter()
        .map(|entry| {
            let name_style = if entry.is_dir {
                Style::default()
                    .fg(theme.folder)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text)
            };
            let line = Line::from(vec![
                Span::styled(entry.prefix.as_str(), Style::default().fg(theme.accent_dim)),
                Span::styled(entry.icon, Style::default().fg(entry.icon_color)),
                Span::raw(" "),
                Span::styled(entry.label.as_str(), name_style),
                Span::styled(
                    if entry.is_dir { "/" } else { "" },
                    Style::default().fg(theme.accent_dim),
                ),
            ]);
            ListItem::new(line)
        })
        .collect();

    let highlight = if focused {
        Style::default()
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    let list = List::new(items)
        .highlight_symbol("▌ ")
        .highlight_style(highlight);
    let mut state = ListState::default().with_selected(Some(app.selected_tree));
    frame.render_stateful_widget(list, inner, &mut state);
}

fn draw_preview(frame: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.theme;
    let (icon, icon_color, rel) = app
        .selected_entry()
        .map(|entry| (entry.icon, entry.icon_color, entry.rel.clone()))
        .unwrap_or(("", theme.muted, "Preview".to_string()));
    let focused = app.focus == Focus::Preview;
    let block = panel(
        theme,
        Line::from(vec![
            Span::raw(" "),
            Span::styled(icon, Style::default().fg(icon_color)),
            Span::raw(" "),
            Span::styled(rel, Style::default().fg(theme.text)),
            Span::raw(" "),
        ]),
        focused,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if let Some(image) = app.image.as_mut() {
        frame.render_stateful_widget(StatefulImage::new().resize(Resize::Fit(None)), inner, image);
        return;
    }
    if let Some(markdown) = &app.markdown {
        let options = Options::new(MarkdownStyle { theme });
        let text = tui_markdown::from_str_with_options(markdown, &options);
        frame.render_widget(Paragraph::new(text).scroll((app.preview_scroll, 0)), inner);
        return;
    }
    if let Some(text) = &app.text {
        frame.render_widget(
            Paragraph::new(text.as_str())
                .style(Style::default().fg(theme.text))
                .scroll((app.preview_scroll, 0)),
            inner,
        );
        return;
    }
    if let Some(error) = &app.preview_error {
        frame.render_widget(
            Paragraph::new(error.as_str()).style(Style::default().fg(theme.warning)),
            inner,
        );
        return;
    }
    frame.render_widget(
        Paragraph::new("Select a file from the tree.").style(Style::default().fg(theme.muted)),
        inner,
    );
}

fn protocol_name(protocol: ProtocolType) -> &'static str {
    match protocol {
        ProtocolType::Halfblocks => "halfblocks",
        ProtocolType::Sixel => "sixel",
        ProtocolType::Kitty => "kitty",
        ProtocolType::Iterm2 => "iterm2",
    }
}

#[derive(Clone, Copy)]
struct MarkdownStyle {
    theme: Theme,
}

impl StyleSheet for MarkdownStyle {
    fn heading(&self, level: u8) -> Style {
        let color = match level {
            1 => self.theme.accent,
            2 => self.theme.markdown,
            _ => self.theme.text_bright,
        };
        let style = Style::new().fg(color).add_modifier(Modifier::BOLD);
        if level == 1 {
            style.add_modifier(Modifier::UNDERLINED)
        } else {
            style
        }
    }

    fn code(&self) -> Style {
        Style::new().fg(self.theme.code).bg(self.theme.selection_bg)
    }

    fn link(&self) -> Style {
        Style::new()
            .fg(self.theme.accent)
            .add_modifier(Modifier::UNDERLINED)
    }

    fn blockquote(&self) -> Style {
        Style::new().fg(self.theme.markdown)
    }

    fn heading_meta(&self) -> Style {
        Style::new().fg(self.theme.muted)
    }

    fn metadata_block(&self) -> Style {
        Style::new().fg(self.theme.config)
    }

    fn html(&self) -> Style {
        Style::new().fg(self.theme.muted)
    }

    fn math_inline(&self) -> Style {
        Style::new()
            .fg(self.theme.markdown)
            .add_modifier(Modifier::ITALIC)
    }

    fn math_display(&self) -> Style {
        Style::new().fg(self.theme.markdown)
    }

    fn footnote_ref(&self) -> Style {
        Style::new()
            .fg(self.theme.muted)
            .add_modifier(Modifier::ITALIC)
    }

    fn footnote_def(&self) -> Style {
        Style::new().fg(self.theme.muted)
    }

    fn definition_term(&self) -> Style {
        Style::new()
            .fg(self.theme.text_bright)
            .add_modifier(Modifier::BOLD)
    }

    fn definition_description(&self) -> Style {
        Style::new().fg(self.theme.text)
    }

    fn alert(&self, kind: AlertKind) -> Style {
        let color = match kind {
            AlertKind::Note => self.theme.accent,
            AlertKind::Tip => self.theme.markdown,
            AlertKind::Important => self.theme.folder,
            AlertKind::Warning => self.theme.warning,
            AlertKind::Caution => self.theme.rust,
        };
        Style::new().fg(color)
    }

    fn table_header(&self) -> Style {
        Style::new()
            .fg(self.theme.accent)
            .add_modifier(Modifier::BOLD)
    }

    fn table_cell(&self) -> Style {
        Style::new().fg(self.theme.text)
    }

    fn table_border(&self) -> Style {
        Style::new().fg(self.theme.accent_dim)
    }

    fn list_marker(&self) -> Style {
        Style::new().fg(self.theme.accent)
    }

    fn image_alt(&self) -> Style {
        Style::new()
            .fg(self.theme.muted)
            .add_modifier(Modifier::ITALIC)
    }
}

fn build_tree(root: &Path, theme: &Theme) -> Vec<TreeEntry> {
    let mut entries = Vec::new();
    walk_tree(root, root, "", &mut entries, theme);
    entries
}

fn walk_tree(root: &Path, dir: &Path, prefix: &str, entries: &mut Vec<TreeEntry>, theme: &Theme) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = read_dir.filter_map(Result::ok).collect();
    children.sort_by(|left, right| {
        let left_dir = left.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        let right_dir = right.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        right_dir
            .cmp(&left_dir)
            .then_with(|| left.file_name().cmp(&right.file_name()))
    });

    let child_count = children.len();
    for (index, child) in children.into_iter().enumerate() {
        let name = child.file_name();
        let name = name.to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let is_last = index + 1 == child_count;
        let path = child.path();
        let is_dir = child.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let (icon, icon_color) = entry_icon(&name, is_dir, theme);
        entries.push(TreeEntry {
            path: path.clone(),
            label: name,
            rel,
            prefix: format!("{prefix}{}", if is_last { "└─ " } else { "├─ " }),
            icon,
            icon_color,
            is_dir,
        });
        if is_dir {
            let next_prefix = format!("{prefix}{}", if is_last { "   " } else { "│  " });
            walk_tree(root, &path, &next_prefix, entries, theme);
        }
    }
}

fn entry_icon(name: &str, is_dir: bool, theme: &Theme) -> (&'static str, Color) {
    if is_dir {
        return ("", theme.folder);
    }
    let lower = name.to_ascii_lowercase();
    let extension = lower.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    match extension {
        "rs" => ("", theme.rust),
        "md" | "markdown" | "mdown" | "mkd" => ("", theme.markdown),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => ("", theme.image),
        "toml" | "yaml" | "yml" | "json" | "ini" | "conf" => ("", theme.config),
        "sh" | "bash" | "zsh" | "fish" => ("", theme.code),
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => ("", theme.code),
        "py" => ("", theme.code),
        "go" => ("", theme.code),
        "c" | "h" => ("", theme.code),
        "cpp" | "hpp" | "cc" | "cxx" => ("", theme.code),
        "html" | "htm" => ("", theme.code),
        "css" | "scss" | "sass" => ("", theme.code),
        "lock" => ("", theme.config),
        _ if lower.starts_with("readme") => ("", theme.markdown),
        _ if lower.starts_with("license") || lower.starts_with("licence") => ("", theme.config),
        _ if lower.starts_with(".git") => ("", theme.rust),
        _ => ("", theme.muted),
    }
}

fn initial_tree_index(entries: &[TreeEntry]) -> usize {
    entries
        .iter()
        .position(|entry| !entry.is_dir && entry.label.to_ascii_lowercase().starts_with("readme"))
        .or_else(|| entries.iter().position(|entry| !entry.is_dir))
        .unwrap_or(0)
}

fn is_image_extension(extension: &str) -> bool {
    matches!(extension, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
}

fn is_markdown_extension(extension: &str) -> bool {
    matches!(extension, "md" | "markdown" | "mdown" | "mkd")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, is_dir: bool) -> TreeEntry {
        TreeEntry {
            path: PathBuf::from(label),
            label: label.to_string(),
            rel: label.to_string(),
            prefix: String::new(),
            icon: "",
            icon_color: Color::Reset,
            is_dir,
        }
    }

    #[test]
    fn normalizes_github_shorthand() {
        assert_eq!(
            normalize_url("owner/repo").unwrap(),
            "https://github.com/owner/repo"
        );
    }

    #[test]
    fn normalizes_bare_domain() {
        assert_eq!(
            normalize_url("gitlab.com/owner/repo").unwrap(),
            "https://gitlab.com/owner/repo"
        );
    }

    #[test]
    fn keeps_explicit_urls() {
        assert_eq!(
            normalize_url("https://example.com/a/b.git").unwrap(),
            "https://example.com/a/b.git"
        );
        assert_eq!(
            normalize_url("git@example.com:owner/repo.git").unwrap(),
            "git@example.com:owner/repo.git"
        );
        assert_eq!(
            normalize_url("ssh://git@example.com/owner/repo").unwrap(),
            "ssh://git@example.com/owner/repo"
        );
        assert_eq!(
            normalize_url("file:///tmp/repo").unwrap(),
            "file:///tmp/repo"
        );
    }

    #[test]
    fn rejects_empty_url() {
        assert_eq!(normalize_url("   ").unwrap_err(), "empty URL");
    }

    #[test]
    fn extracts_repo_names() {
        assert_eq!(repo_name_from_url("https://github.com/a/b.git"), "b");
        assert_eq!(
            repo_name_from_url("git@example.com:owner/cool.repo.git"),
            "cool.repo"
        );
        assert_eq!(repo_name_from_url("file:///tmp/some_repo/"), "some_repo");
    }

    #[test]
    fn repo_dirs_are_stable_and_distinct() {
        let cache = Path::new("/tmp/cache");
        let first = repo_dir(cache, "https://example.com/a/b");
        let second = repo_dir(cache, "https://example.com/a/b");
        let other = repo_dir(cache, "https://example.com/a/c");
        assert_eq!(first, second);
        assert_ne!(first, other);
    }

    #[test]
    fn detects_preview_extensions() {
        assert!(is_image_extension("png"));
        assert!(is_image_extension("webp"));
        assert!(!is_image_extension("rs"));
        assert!(is_markdown_extension("md"));
        assert!(is_markdown_extension("markdown"));
        assert!(!is_markdown_extension("txt"));
    }

    #[test]
    fn initial_index_prefers_readme() {
        let entries = vec![
            entry("src", true),
            entry("Cargo.toml", false),
            entry("README.md", false),
        ];
        assert_eq!(initial_tree_index(&entries), 2);
    }

    #[test]
    fn initial_index_falls_back_to_first_file() {
        let entries = vec![
            entry("src", true),
            entry("main.rs", false),
            entry("lib.rs", false),
        ];
        assert_eq!(initial_tree_index(&entries), 1);
    }

    #[test]
    fn initial_index_handles_empty_tree() {
        assert_eq!(initial_tree_index(&[]), 0);
    }
}
