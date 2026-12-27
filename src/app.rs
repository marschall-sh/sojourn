use anyhow::Result;
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::Backend, Terminal};
use std::collections::HashSet;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use crate::activity::{Activity, Target};
use crate::config::{Config, HostOverride, InventoryConfig};
use crate::theme::Theme;
use crate::inventory::{
    ansible::AnsibleInventory,
    shell_alias::ShellAliasInventory,
    ssh_config::SshConfigInventory,
    teleport::{self, find_tsh_binary, TeleportInventory},
    yaml_config::YamlInventory,
    Host, InventorySource,
};
use crate::search::SearchEngine;
use crate::ui;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod proptests;

#[derive(Debug, Clone, PartialEq)]
pub enum EditField {
    User,
    Alias,
    Label,
    JumpHost,
}

impl EditField {
    pub fn next(&self) -> Self {
        match self {
            EditField::User     => EditField::Alias,
            EditField::Alias    => EditField::Label,
            EditField::Label    => EditField::JumpHost,
            EditField::JumpHost => EditField::User,
        }
    }
    pub fn prev(&self) -> Self {
        match self {
            EditField::User     => EditField::JumpHost,
            EditField::Alias    => EditField::User,
            EditField::Label    => EditField::Alias,
            EditField::JumpHost => EditField::Label,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EditState {
    pub host_idx: usize,
    pub user_input: String,
    pub alias_input: String,
    pub label_input: String,
    pub jump_input: String,
    pub active_field: EditField,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Search,
    Navigate,
    Details,
    Help,
    EditHost,
    EditTeleportUser,
    TeleportLoginPick,
    ConfirmLaunch,
}

/// One marked host to open in its own tmux window.
pub struct Launch {
    pub name: String,
    /// Shell-quoted; tmux runs it through the shell.
    pub command: String,
}

pub struct LaunchState {
    pub from: Mode,
    pub targets: Vec<Launch>,
}

pub fn tmux_args(l: &Launch) -> Vec<String> {
    ["new-window", "-d", "-n", &l.name, &l.command].map(String::from).to_vec()
}

pub struct EditTeleportUserState {
    pub input: String,
}

pub struct LoginPickState {
    pub copy_only: bool,
    pub return_mode: Mode,
    pub logins: Vec<String>,
    pub cursor: usize,
    pub host: Host,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceFilter {
    All,
    SshOnly,
    TeleportOnly,
}

impl SourceFilter {
    pub fn cycle(&self) -> Self {
        match self {
            SourceFilter::All           => SourceFilter::SshOnly,
            SourceFilter::SshOnly       => SourceFilter::TeleportOnly,
            SourceFilter::TeleportOnly  => SourceFilter::All,
        }
    }
}

#[derive(Default)]
struct Batch {
    activity: Option<Activity>,
    hosts: Vec<Host>,
    logins: Vec<String>,
    expires: Option<i64>,
    status: Option<String>,
    remote_only: bool,
    finished: bool,
}

pub struct App {
    pub config: Config,
    pub theme: &'static Theme,
    pub hosts: Vec<Host>,
    pub filtered: Vec<(usize, i64)>,
    pub query: String,
    pub list_cursor: usize,
    pub list_scroll: usize,
    pub list_page_size: usize,
    pub multi_selected: HashSet<usize>,
    pub mode: Mode,
    pub source_filter: SourceFilter,
    pub edit_state: Option<EditState>,
    pub edit_teleport_user: Option<EditTeleportUserState>,
    pub login_pick: Option<LoginPickState>,
    pub teleport_logins: Vec<String>,
    pub teleport_expires: Option<i64>,
    pub status: Option<String>,
    pub should_quit: bool,
    search_engine: SearchEngine,
    pending: Option<Receiver<Batch>>,
    focus_changed: bool,
    pub tmux: bool,
    pub launch: Option<LaunchState>,
    activity: Activity,
}

impl App {
    pub fn new(config: Config, initial_query: String) -> Result<Self> {
        let theme = Theme::by_name(&config.settings.theme);
        let mut app = Self {
            theme,
            config,
            hosts: Vec::new(),
            filtered: Vec::new(),
            query: initial_query,
            list_cursor: 0,
            list_scroll: 0,
            list_page_size: 20,
            multi_selected: HashSet::new(),
            mode: Mode::Search,
            source_filter: SourceFilter::All,
            edit_state: None,
            edit_teleport_user: None,
            login_pick: None,
            teleport_logins: Vec::new(),
            teleport_expires: None,
            status: None,
            should_quit: false,
            search_engine: SearchEngine::new(),
            pending: None,
            focus_changed: false,
            tmux: std::env::var_os("TMUX").is_some(),
            launch: None,
            activity: Activity::default(),
        };
        if !app.config.inventory.is_empty() || app.teleport_enabled() {
            app.refresh()?;
        }
        Ok(app)
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    fn refresh(&mut self) -> Result<()> {
        if self.loading() { return Ok(()); }
        let (tx, rx) = mpsc::channel();
        let config = self.config.clone();
        // Refresh existing rows atomically. Only initial load publishes local rows early.
        let initial = self.hosts.is_empty();
        let staged = initial && self.teleport_enabled();
        std::thread::Builder::new().name("inventory".into()).spawn(move || {
            let mut batch = Batch::default();
            batch.load_local(&config);
            if initial {
                if let Some(home) = dirs::home_dir() {
                    match Activity::load(home.join(".config/sojourn"), config.settings.history) {
                        Ok(activity) => batch.activity = Some(activity),
                        Err(e) => batch.status = Some(format!("Local activity unavailable: {e}")),
                    }
                }
            }
            if staged {
                let status = batch.status.clone();
                if tx.send(batch).is_err() { return; }
                batch = Batch { remote_only: true, status, ..Batch::default() };
            }
            batch.load_teleport(&config);
            batch.finished = true;
            let _ = tx.send(batch);
        })?;
        self.pending = Some(rx);
        self.status = Some("Loading inventory…".into());
        Ok(())
    }

    fn apply_batch(&mut self, batch: Batch) {
        let focus = self.selected_host().map(|h| Target::new(h, &self.config));
        if let Some(activity) = batch.activity { self.activity = activity; }
        if !batch.remote_only {
            self.hosts.clear();
            self.multi_selected.clear();
        }
        self.hosts.extend(batch.hosts);
        self.teleport_logins = batch.logins;
        self.teleport_expires = batch.expires;
        if batch.finished { self.pending = None; }
        self.status = batch.status.or_else(|| self.loading().then(|| "Loading Teleport…".into()));
        self.refilter_focused(focus);
    }

    fn refilter_focused(&mut self, focus: Option<Target>) {
        self.update_filter();
        if let Some(old) = focus {
            if let Some(pos) = self.filtered.iter().position(|&(idx, _)| {
                Target::new(&self.hosts[idx], &self.config) == old
            }) {
                self.list_cursor = pos;
            } else if !self.filtered.is_empty() {
                self.focus_changed = true;
                self.status = Some("Focused host disappeared during refresh".into());
            }
        }
    }

    pub fn is_favorite(&self, host: &Host) -> bool {
        !self.activity.is_empty() && self.activity.favorite(&Target::new(host, &self.config))
    }

    fn toggle_favorite(&mut self) {
        let Some(host) = self.selected_host() else { return; };
        let key = Target::new(host, &self.config);
        if let Err(e) = self.activity.toggle(key.clone()) {
            self.status = Some(format!("Favorite not saved: {e}"));
        }
        self.refilter_focused(Some(key));
    }

    fn record_success(&mut self, host: &Host) {
        if !self.config.settings.history { return; }
        let key = Target::new(host, &self.config);
        if let Err(e) = self.activity.record(key.clone()) {
            self.status = Some(format!("History not saved: {e}"));
        }
        self.refilter_focused(Some(key));
    }

    fn record_login(&mut self, host: &Host, login: &str) {
        if !self.config.settings.history || login.is_empty() { return; }
        if let Err(e) = self.activity.record_login(Target::new(host, &self.config), login) {
            self.status = Some(format!("Login not saved: {e}"));
        }
    }

    pub(crate) fn poll_inventory(&mut self) -> bool {
        let Some(rx) = &self.pending else { return false; };
        match rx.try_recv() {
            Ok(batch) => self.apply_batch(batch),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.status = Some("Inventory worker stopped. Ctrl+R to retry.".into());
            }
        }
        true
    }
}

impl Batch {
    fn load_local(&mut self, config: &Config) {
        for inv_config in &config.inventory {
            match inv_config {
                InventoryConfig::Ansible { path } => {
                    let inv = AnsibleInventory {
                        pattern: path.clone(),
                    };
                    match inv.load() {
                        Ok(hosts) => self.hosts.extend(hosts),
                        Err(e) => {
                            self.status =
                                Some(format!("Warning: Ansible inventory failed: {}", e))
                        }
                    }
                }
                InventoryConfig::SshConfig { path } => {
                    let inv = SshConfigInventory { path: path.clone() };
                    match inv.load() {
                        Ok(hosts) => self.hosts.extend(hosts),
                        Err(e) => {
                            self.status = Some(format!("Warning: SSH config failed: {}", e))
                        }
                    }
                }
                InventoryConfig::Yaml { path } => {
                    let inv = YamlInventory { path: path.clone() };
                    match inv.load() {
                        Ok(hosts) => self.hosts.extend(hosts),
                        Err(e) => {
                            self.status = Some(format!("Warning: YAML config failed: {}", e))
                        }
                    }
                }
                InventoryConfig::ShellAlias { path } => {
                    let inv = ShellAliasInventory { path: path.clone() };
                    match inv.load() {
                        Ok(hosts) => self.hosts.extend(hosts),
                        Err(e) => {
                            self.status =
                                Some(format!("Warning: shell alias scan failed: {}", e))
                        }
                    }
                }
            }
        }

        apply_config(&mut self.hosts, config);

        // Remove noise and duplicates
        self.hosts = clean_hosts(std::mem::take(&mut self.hosts));
    }

    fn load_teleport(&mut self, config: &Config) {
        let Some(tp) = config.teleport.as_ref().filter(|tp| tp.enabled) else { return; };
        let inv = TeleportInventory {
            tsh_binary: tp.tsh_binary.clone().or_else(find_tsh_binary).unwrap_or_else(|| "tsh".into()),
            proxy: tp.proxy.clone(),
        };
        match inv.session() {
            Err(_) => self.status = Some("Teleport: tsh unavailable. Check tsh_binary in setup.".into()),
            Ok(None) => self.status = Some("Teleport: sign in with l in list mode".into()),
            Ok(Some(session)) => {
                self.logins = session.logins;
                self.expires = session.expires;
                if let Some(expires) = session.expires {
                    if expires - teleport::now() < 15 * 60 {
                        self.status = Some(format!(
                            "Teleport session {}: press l in list mode",
                            teleport::remaining(expires, teleport::now())
                        ));
                    }
                }
                match inv.load() {
                    Ok(mut hosts) => {
                        apply_config(&mut hosts, config);
                        self.hosts.extend(clean_hosts(hosts));
                    }
                    Err(e) => self.status = Some(format!("Teleport: {e}")),
                }
            }
        }
    }
}

impl App {
    pub fn update_filter(&mut self) {
        if self.query.trim().is_empty() {
            self.filtered = (0..self.hosts.len()).map(|i| (i, 0i64)).collect();
            self.filtered
                .sort_by(|a, b| self.hosts[a.0].hostname.cmp(&self.hosts[b.0].hostname));
            // Stable: ties remain alphabetical, and fuzzy searches keep their match scores.
            if !self.activity.is_empty() {
                self.filtered.sort_by_cached_key(|&(idx, _)| {
                    self.activity.rank(&Target::new(&self.hosts[idx], &self.config))
                });
            }
        } else {
            self.filtered = self.search_engine.search(&self.query, &self.hosts, |h| {
                let label = h.ip.as_deref().and_then(|ip| self.config.label_for_ip(ip));
                label.map(|l| l.label.clone())
            });
        }

        // Apply source filter
        self.filtered.retain(|(idx, _)| {
            match self.source_filter {
                SourceFilter::All          => true,
                SourceFilter::SshOnly      => self.hosts[*idx].source != "teleport",
                SourceFilter::TeleportOnly => self.hosts[*idx].source == "teleport",
            }
        });

        self.list_cursor = 0;
        self.list_scroll = 0;
    }

    pub fn teleport_enabled(&self) -> bool {
        self.config.teleport.as_ref().is_some_and(|tp| tp.enabled)
    }

    pub fn cycle_source_filter(&mut self) {
        if !self.teleport_enabled() { return; }
        self.source_filter = self.source_filter.cycle();
        self.update_filter();
    }

    pub fn selected_host(&self) -> Option<&Host> {
        self.filtered
            .get(self.list_cursor)
            .map(|(idx, _)| &self.hosts[*idx])
    }

    pub fn move_up(&mut self) {
        if self.list_cursor > 0 {
            self.list_cursor -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.list_cursor + 1 < self.filtered.len() {
            self.list_cursor += 1;
        }
    }

    pub fn move_page_up(&mut self) {
        self.list_cursor = self.list_cursor.saturating_sub(self.list_page_size);
    }

    pub fn move_page_down(&mut self) {
        let max = self.filtered.len().saturating_sub(1);
        self.list_cursor = (self.list_cursor + self.list_page_size).min(max);
    }

    pub fn toggle_multi_select(&mut self) {
        if let Some((host_idx, _)) = self.filtered.get(self.list_cursor) {
            let idx = *host_idx;
            if self.multi_selected.contains(&idx) {
                self.multi_selected.remove(&idx);
            } else {
                self.multi_selected.insert(idx);
            }
        }
        self.move_down();
    }

    pub fn highlight_indices(&self, text: &str) -> Vec<usize> {
        if self.query.trim().is_empty() {
            return vec![];
        }
        self.search_engine.highlight_indices(text, &self.query)
    }

    pub fn run<B: Backend<Error: Send + Sync + 'static>>(&mut self, terminal: &mut Terminal<B>) -> Result<()> {
        let mut dirty = true;
        while !self.should_quit {
            if matches!(self.mode, Mode::Search | Mode::Navigate) {
                dirty |= self.poll_inventory();
            }
            if dirty {
                terminal.draw(|f| ui::render(f, self))?;
                dirty = false;
            }
            if self.loading() && !event::poll(Duration::from_millis(25))? { continue; }
            match event::read()? {
                Event::Key(key) if key.kind != event::KeyEventKind::Release => {
                    self.handle_key(key, terminal)?;
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
        Ok(())
    }

    fn handle_key<B: Backend<Error: Send + Sync + 'static>>(
        &mut self,
        key: crossterm::event::KeyEvent,
        terminal: &mut Terminal<B>,
    ) -> Result<()> {
        use KeyCode::*;
        use KeyModifiers as KM;

        if matches!(self.mode, Mode::Search | Mode::Navigate) && key.modifiers == KM::CONTROL {
            match key.code {
                Char('f') => {
                    self.toggle_favorite();
                    return Ok(());
                }
                Char('r') => return self.refresh(),
                Char('y') => return self.host_action(terminal, true),
                _ => {}
            }
        }
        if key.code != Enter && matches!(self.mode, Mode::Search | Mode::Navigate) {
            self.focus_changed = false;
        }
        match self.mode {
            Mode::ConfirmLaunch => match key.code {
                Enter | Char('y') => self.open_launch(),
                Esc | Char('n') | Char('q') => {
                    if let Some(state) = self.launch.take() { self.mode = state.from; }
                }
                _ => {}
            },
            Mode::Details => match key.code {
                Esc | Char('d') | Char('q') => self.mode = Mode::Navigate,
                _ => {}
            },
            Mode::Help => match key.code {
                Esc | Char('q') | Char('?') | F(1) => self.mode = Mode::Navigate,
                _ => {}
            },

            Mode::Search => match (key.modifiers, key.code) {
                (_, Esc) => {
                    if self.query.is_empty() {
                        self.mode = Mode::Navigate;
                    } else {
                        self.query.clear();
                        self.update_filter();
                    }
                }
                (_, Backspace) => {
                    self.query.pop();
                    self.update_filter();
                }
                (KM::CONTROL, Char('u')) => {
                    self.query.clear();
                    self.update_filter();
                }
                (KM::CONTROL, Char('c')) | (KM::CONTROL, Char('d')) => {
                    self.should_quit = true;
                }
                (_, Tab) => self.mode = Mode::Navigate,
                (_, Down) | (KM::CONTROL, Char('n')) => self.move_down(),
                (_, Up) | (KM::CONTROL, Char('p')) => self.move_up(),
                (_, PageDown) => self.move_page_down(),
                (_, PageUp) => self.move_page_up(),
                (_, Enter) => self.host_action(terminal, false)?,
                (mods, Char(c)) if !mods.contains(KM::CONTROL) => {
                    self.query.push(c);
                    self.update_filter();
                }
                _ => {}
            },

            Mode::Navigate => match (key.modifiers, key.code) {
                (_, Esc) if !self.query.is_empty() => {
                    self.query.clear();
                    self.update_filter();
                }
                (_, Char('q')) | (KM::CONTROL, Char('c')) => {
                    self.should_quit = true;
                }
                (_, Char('?')) | (_, F(1)) => {
                    self.mode = Mode::Help;
                }
                (_, Tab | Char('/') | Char('i') | Char('s')) => {
                    self.mode = Mode::Search;
                }
                (_, Down) | (_, Char('j')) => {
                    self.move_down();
                }
                (_, Up) | (_, Char('k')) => {
                    self.move_up();
                }
                (_, PageDown) => {
                    self.move_page_down();
                }
                (_, PageUp) => {
                    self.move_page_up();
                }
                (_, Enter) => self.host_action(terminal, false)?,
                (_, Char(' ')) => {
                    self.toggle_multi_select();
                }
                (KM::CONTROL, Char('a')) => {
                    for (idx, _) in &self.filtered {
                        self.multi_selected.insert(*idx);
                    }
                }
                (KM::CONTROL, Char('d')) => {
                    self.multi_selected.clear();
                }
                (KM::NONE, Char('d')) if self.selected_host().is_some() => self.mode = Mode::Details,
                (_, Char('f')) => {
                    self.cycle_source_filter();
                }
                (_, Char('c' | 'e' | 'l')) if self.loading() => {
                    self.status = Some("Wait for inventory refresh to finish".into());
                }
                (_, Char('c')) => {
                    self.open_config_in_editor(terminal)?;
                }
                (_, Char('e')) => {
                    if self.selected_host().map(|h| h.source == "teleport").unwrap_or(false) {
                        self.open_teleport_user_overlay();
                    } else {
                        self.open_edit_overlay();
                    }
                }
                (_, Char('l')) => {
                    if self.config.teleport.as_ref().map(|t| t.enabled).unwrap_or(false) {
                        self.teleport_relogin(terminal)?;
                    }
                }
                _ => {}
            },

            Mode::EditHost => {
                if let Some(state) = self.edit_state.as_mut() {
                    match (key.modifiers, key.code) {
                        (_, Esc) => {
                            self.edit_state = None;
                            self.mode = Mode::Navigate;
                        }
                        (_, Tab) => {
                            state.active_field = state.active_field.next();
                        }
                        (_, BackTab) => {
                            state.active_field = state.active_field.prev();
                        }
                        (_, Backspace) => {
                            match state.active_field {
                                EditField::User     => { state.user_input.pop(); }
                                EditField::Alias    => { state.alias_input.pop(); }
                                EditField::Label    => { state.label_input.pop(); }
                                EditField::JumpHost => { state.jump_input.pop(); }
                            }
                        }
                        (KM::CONTROL, Char('u')) => {
                            match state.active_field {
                                EditField::User     => state.user_input.clear(),
                                EditField::Alias    => state.alias_input.clear(),
                                EditField::Label    => state.label_input.clear(),
                                EditField::JumpHost => state.jump_input.clear(),
                            }
                        }
                        (_, Enter) => {
                            self.save_edit_overlay()?;
                        }
                        (_, Char(c)) => {
                            match state.active_field {
                                EditField::User     => state.user_input.push(c),
                                EditField::Alias    => state.alias_input.push(c),
                                EditField::Label    => state.label_input.push(c),
                                EditField::JumpHost => state.jump_input.push(c),
                            }
                        }
                        _ => {}
                    }
                }
            }

            Mode::EditTeleportUser => {
                if let Some(state) = self.edit_teleport_user.as_mut() {
                    match (key.modifiers, key.code) {
                        (_, Esc) => {
                            self.edit_teleport_user = None;
                            self.mode = Mode::Navigate;
                        }
                        (_, Enter) => {
                            self.save_teleport_user_overlay()?;
                            // Identity changed — re-authenticate immediately with the new --user
                            if self.config.teleport.as_ref().map(|t| t.enabled).unwrap_or(false) {
                                self.teleport_relogin(terminal)?;
                            }
                        }
                        (_, Backspace) => { state.input.pop(); }
                        (KM::CONTROL, Char('u')) => { state.input.clear(); }
                        (_, Char(c)) => { state.input.push(c); }
                        _ => {}
                    }
                }
            }

            Mode::TeleportLoginPick => {
                match key.code {
                    Esc => {
                        self.mode = self.login_pick.take().map_or(Mode::Navigate, |p| p.return_mode);
                    }
                    Up | Char('k') => {
                        if let Some(p) = &mut self.login_pick {
                            if p.cursor > 0 { p.cursor -= 1; }
                        }
                    }
                    Down | Char('j') => {
                        if let Some(p) = &mut self.login_pick {
                            if p.cursor + 1 < p.logins.len() { p.cursor += 1; }
                        }
                    }
                    Enter => {
                        if let Some(p) = self.login_pick.take() {
                            let login = p.logins[p.cursor].clone();
                            self.mode = p.return_mode;
                            if p.copy_only {
                                self.copy_connection(&p.host, &login);
                            } else {
                                self.execute_tsh_with_login(terminal, p.host, login)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn open_edit_overlay(&mut self) {
        if let Some((host_idx, _)) = self.filtered.get(self.list_cursor) {
            let host = &self.hosts[*host_idx];
            self.edit_state = Some(EditState {
                host_idx: *host_idx,
                user_input:  host.user.clone().unwrap_or_default(),
                alias_input: host.alias.clone().unwrap_or_default(),
                label_input: host.label.clone().unwrap_or_default(),
                jump_input:  host.jump_host.clone().unwrap_or_default(),
                active_field: EditField::User,
            });
            self.mode = Mode::EditHost;
        }
    }

    fn open_teleport_user_overlay(&mut self) {
        let current = self.config.teleport.as_ref()
            .and_then(|t| t.username.clone())
            .unwrap_or_default();
        self.edit_teleport_user = Some(EditTeleportUserState { input: current });
        self.mode = Mode::EditTeleportUser;
    }

    fn save_teleport_user_overlay(&mut self) -> Result<()> {
        let state = match self.edit_teleport_user.take() {
            Some(s) => s,
            None => return Ok(()),
        };
        if let Some(tp) = self.config.teleport.as_mut() {
            tp.username = if state.input.trim().is_empty() {
                None
            } else {
                Some(state.input.trim().to_string())
            };
        }
        crate::wizard::write_config(&self.config)?;
        self.status = Some("Identity saved — re-authenticating…".into());
        self.mode = Mode::Navigate;
        Ok(())
    }

    /// Every marked host, including ones the current search hides. Never guesses
    /// a Teleport login: it must be the only one, or remembered for that host.
    fn plan_launch(&self) -> std::result::Result<Vec<Launch>, String> {
        if !self.tmux {
            return Err("Opening marked hosts needs tmux. Run sojourn inside tmux, or Ctrl+D to clear marks.".into());
        }
        let mut hosts: Vec<&Host> = self.multi_selected.iter().map(|&i| &self.hosts[i]).collect();
        hosts.sort_by(|a, b| a.hostname.cmp(&b.hostname).then_with(|| a.source.cmp(&b.source)));
        let mut targets = Vec::new();
        let mut missing = Vec::new();
        for h in hosts {
            let command = if h.source == "teleport" {
                let remembered = self.activity.login(&Target::new(h, &self.config))
                    .filter(|l| self.teleport_logins.iter().any(|v| v == l));
                let login = match (remembered, self.teleport_logins.as_slice()) {
                    (Some(l), _) => l.to_string(),
                    (None, []) => h.user.clone().unwrap_or_default(),
                    (None, [only]) => only.clone(),
                    (None, _) => { missing.push(h.hostname.clone()); continue; }
                };
                let binary = self.config.teleport.as_ref().and_then(|t| t.tsh_binary.clone())
                    .or_else(find_tsh_binary).unwrap_or_else(|| "tsh".into());
                crate::clipboard::command(&binary, &self.tsh_args(h, &login))
            } else {
                crate::clipboard::command("ssh", &self.ssh_args(h))
            };
            targets.push(Launch { name: h.hostname.clone(), command });
        }
        if !missing.is_empty() {
            return Err(format!("Connect to {} once to choose its SSH login", missing.join(", ")));
        }
        Ok(targets)
    }

    fn open_launch(&mut self) {
        let Some(state) = self.launch.take() else { return; };
        self.mode = state.from;
        let failed: Vec<&str> = state.targets.iter().filter(|l| {
            !Command::new("tmux").args(tmux_args(l))
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                .status().is_ok_and(|s| s.success())
        }).map(|l| l.name.as_str()).collect();
        let opened = state.targets.len() - failed.len();
        self.status = Some(if failed.is_empty() {
            format!("Opened {opened} tmux window(s)")
        } else {
            format!("Opened {opened}; failed: {}", failed.join(", "))
        });
        if failed.is_empty() { self.multi_selected.clear(); }
    }

    fn copy_connection(&mut self, host: &Host, login: &str) {
        let command = if host.source == "teleport" {
            let binary = self.config.teleport.as_ref().and_then(|tp| tp.tsh_binary.as_deref()).unwrap_or("tsh");
            crate::clipboard::command(binary, &self.tsh_args(host, login))
        } else {
            crate::clipboard::command("ssh", &self.ssh_args(host))
        };
        self.status = Some(match crate::clipboard::copy(&command) {
            Ok(()) => format!("Copied command for {}", host.hostname),
            Err(msg) => msg.into(),
        });
    }

    fn host_action<B: Backend<Error: Send + Sync + 'static>>(&mut self, terminal: &mut Terminal<B>, copy_only: bool) -> Result<()> {
        if !copy_only && !self.multi_selected.is_empty() {
            match self.plan_launch() {
                Ok(targets) => {
                    self.launch = Some(LaunchState { from: self.mode.clone(), targets });
                    self.mode = Mode::ConfirmLaunch;
                }
                Err(msg) => self.status = Some(msg),
            }
            return Ok(());
        }
        if let Some(host) = self.selected_host().cloned() {
            if !copy_only && std::mem::take(&mut self.focus_changed) {
                self.status = Some(format!("Target changed to {}. Enter again to connect.", host.hostname));
                return Ok(());
            }
            // teleport.username is for `tsh login` auth only — never used for SSH login selection
            let needs_picker = host.source == "teleport"
                && self.teleport_logins.len() > 1;

            if needs_picker {
                let last = self.activity.login(&Target::new(&host, &self.config));
                let cursor = last.and_then(|l| self.teleport_logins.iter().position(|v| v == l)).unwrap_or(0);
                self.login_pick = Some(LoginPickState {
                    return_mode: self.mode.clone(),
                    copy_only,
                    logins: self.teleport_logins.clone(),
                    cursor,
                    host,
                });
                self.mode = Mode::TeleportLoginPick;
            } else if copy_only {
                let login = self.teleport_logins.first().or(host.user.as_ref()).cloned().unwrap_or_default();
                self.copy_connection(&host, &login);
            } else {
                self.execute_ssh_and_return(terminal)?;
            }
        }
        Ok(())
    }

    fn execute_tsh_with_login<B: Backend<Error: Send + Sync + 'static>>(
        &mut self,
        terminal: &mut Terminal<B>,
        host: Host,
        login: String,
    ) -> Result<()> {
        disable_raw_mode()?;
        execute!(
            std::io::stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture
        )?;
        terminal.show_cursor()?;

        println!("\r\n\x1b[1;36m⚡ Connecting to {} as {} ...\x1b[0m\r\n", host.hostname, login);

        if let Some(tp) = &self.config.teleport {
            let binary = tp.tsh_binary.clone()
                .or_else(find_tsh_binary)
                .unwrap_or_else(|| "tsh".to_string());
            let inv = TeleportInventory { tsh_binary: binary.clone(), proxy: tp.proxy.clone() };
            if !inv.is_logged_in() {
                println!("\r\n\x1b[33mTeleport session expired — press Enter to authenticate\x1b[0m\r\n");
                let _ = std::io::stdin().read_line(&mut String::new());
                let mut login_args = vec!["login".to_string()];
                if let Some(proxy) = &tp.proxy {
                    login_args.push(format!("--proxy={}", proxy));
                }
                if let Some(user) = &tp.username {
                    login_args.push(format!("--user={}", user));
                }
                Command::new(&binary).args(&login_args).status().ok();
            }
        }

        let exit_status = self.tsh_connect_as(&host, &login);
        if exit_status.as_ref().is_ok_and(|s| s.success()) {
            self.record_login(&host, &login);
            self.record_success(&host);
        }

        let quick_exit = exit_status.as_ref().map(|s| !s.success()).unwrap_or(true);

        if self.config.settings.exit_after_connect {
            if quick_exit {
                println!("\r\n\x1b[2m[Press any key to exit...]\x1b[0m");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            self.should_quit = true;
        } else {
            if quick_exit {
                println!("\r\n\x1b[2m[Press any key to return to sojourn...]\x1b[0m");
                let _ = std::io::stdin().read_line(&mut String::new());
            } else {
                println!("\r\n\x1b[2m[Disconnected. Returning to sojourn...]\x1b[0m\r\n");
            }
            enable_raw_mode()?;
            execute!(
                std::io::stdout(),
                EnterAlternateScreen,
                EnableMouseCapture
            )?;
            terminal.clear()?;
            // Drain buffered input from the SSH session (see execute_ssh_and_return)
            while crossterm::event::poll(std::time::Duration::from_millis(0))? {
                let _ = crossterm::event::read();
            }
        }
        Ok(())
    }

    fn save_edit_overlay(&mut self) -> Result<()> {
        let state = match self.edit_state.take() {
            Some(s) => s,
            None    => return Ok(()),
        };

        // Apply in-memory immediately
        let host = &mut self.hosts[state.host_idx];
        host.user      = if state.user_input.is_empty()  { None } else { Some(state.user_input.trim().to_string()) };
        host.alias     = if state.alias_input.is_empty() { None } else { Some(state.alias_input.trim().to_string()) };
        host.label     = if state.label_input.is_empty() { None } else { Some(state.label_input.trim().to_string()) };
        host.jump_host = if state.jump_input.is_empty()  { None } else { Some(state.jump_input.trim().to_string()) };

        let ov = HostOverride {
            hostname:  host.hostname.clone(),
            user:      host.user.clone(),
            alias:     host.alias.clone(),
            label:     host.label.clone(),
            jump_host: host.jump_host.clone(),
        };
        self.config.upsert_override(ov);
        crate::wizard::write_config(&self.config)?;

        self.status = Some(format!("Saved overrides for {}", self.hosts[state.host_idx].hostname));
        self.mode = Mode::Navigate;
        Ok(())
    }

    fn execute_ssh_and_return<B: Backend<Error: Send + Sync + 'static>>(&mut self, terminal: &mut Terminal<B>) -> Result<()> {
        if let Some(host) = self.selected_host().cloned() {
            // Leave alternate screen for SSH
            disable_raw_mode()?;
            execute!(
                std::io::stdout(),
                LeaveAlternateScreen,
                DisableMouseCapture
            )?;
            terminal.show_cursor()?;

            println!("\r\n\x1b[1;36m⚡ Connecting to {} ...\x1b[0m\r\n", host.hostname);

            // For Teleport hosts, check session validity and login if needed
            if host.source == "teleport" {
                if let Some(tp) = &self.config.teleport {
                    let binary = tp.tsh_binary.clone()
                        .or_else(find_tsh_binary)
                        .unwrap_or_else(|| "tsh".to_string());
                    let inv = TeleportInventory {
                        tsh_binary: binary.clone(),
                        proxy: tp.proxy.clone(),
                    };
                    if !inv.is_logged_in() {
                        println!("\r\n\x1b[33mTeleport session expired — press Enter to authenticate\x1b[0m\r\n");
                        let _ = std::io::stdin().read_line(&mut String::new());
                        let mut login_args = vec!["login".to_string()];
                        if let Some(proxy) = &tp.proxy {
                            login_args.push(format!("--proxy={}", proxy));
                        }
                        if let Some(user) = &tp.username {
                            login_args.push(format!("--user={}", user));
                        }
                        Command::new(&binary).args(&login_args).status().ok();
                    }
                }
            }

            let exit_status = self.ssh_connect(&host);
            if exit_status.as_ref().is_ok_and(|s| s.success()) { self.record_success(&host); }

            // If SSH exited immediately (e.g. host key check failed / changed),
            // pause so the user can read the error before the TUI redraws over it.
            let quick_exit = exit_status.as_ref()
                .map(|s| !s.success())
                .unwrap_or(true);

            if self.config.settings.exit_after_connect {
                // Exit sojourn entirely — just print a newline and return
                if quick_exit {
                    println!("\r\n\x1b[2m[Press any key to exit...]\x1b[0m");
                    let _ = std::io::stdin().read_line(&mut String::new());
                }
                self.should_quit = true;
            } else {
                if quick_exit {
                    println!("\r\n\x1b[2m[Press any key to return to sojourn...]\x1b[0m");
                    let _ = std::io::stdin().read_line(&mut String::new());
                } else {
                    println!("\r\n\x1b[2m[Disconnected. Returning to sojourn...]\x1b[0m\r\n");
                }
                // Re-enter TUI
                enable_raw_mode()?;
                execute!(
                    std::io::stdout(),
                    EnterAlternateScreen,
                    EnableMouseCapture
                )?;
                terminal.clear()?;
                // Drain any keypresses buffered during the SSH session (Linux
                // does not flush the terminal input queue when a subprocess exits,
                // so a stray Enter from typing "exit\n" would immediately trigger
                // another connect if we don't consume it here).
                // Drain buffered keypresses; use unwrap_or(false) so a poll
                // error on Linux doesn't abort TUI restore mid-flight.
                for _ in 0..32 {
                    match crossterm::event::poll(std::time::Duration::from_millis(0)) {
                        Ok(true) => { let _ = crossterm::event::read(); }
                        _ => break,
                    }
                }
            }
        }
        Ok(())
    }

    fn ssh_connect(&self, host: &Host) -> Result<std::process::ExitStatus> {
        if host.source == "teleport" {
            return self.tsh_connect(host);
        }

        let status = Command::new("ssh").args(self.ssh_args(host)).status()?;
        Ok(status)
    }

    pub fn ssh_args(&self, host: &Host) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(jump) = &host.jump_host {
            args.push("-J".to_string());
            args.push(jump.clone());
        }

        if let Some(id_file) = &host.identity_file {
            args.push("-i".to_string());
            args.push(shellexpand::tilde(id_file).to_string());
        }

        if let Some(port) = host.port {
            args.push("-p".to_string());
            args.push(port.to_string());
        }

        if let Some(extra) = &self.config.settings.ssh_extra_args {
            for arg in extra.split_whitespace() {
                args.push(arg.to_string());
            }
        }

        args.push(host.connect_target());

        args
    }

    fn tsh_connect(&self, host: &Host) -> Result<std::process::ExitStatus> {
        // teleport.username is for `tsh login` auth only — not used here.
        // SSH login: first available tsh login from `tsh status`, then host-level user, then none.
        let login = self.teleport_logins.first()
            .cloned()
            .or_else(|| host.user.clone())
            .unwrap_or_default();
        self.tsh_connect_as(host, &login)
    }

    fn tsh_connect_as(&self, host: &Host, login: &str) -> Result<std::process::ExitStatus> {
        let tp = match &self.config.teleport {
            Some(t) => t,
            None => anyhow::bail!("Teleport config missing"),
        };

        let binary = tp.tsh_binary.clone()
            .or_else(find_tsh_binary)
            .unwrap_or_else(|| "tsh".to_string());

        Ok(Command::new(binary).args(self.tsh_args(host, login)).status()?)
    }

    pub fn tsh_args(&self, host: &Host, login: &str) -> Vec<String> {
        let mut args = vec!["ssh".to_owned()];
        if let Some(proxy) = self.config.teleport.as_ref().and_then(|tp| tp.proxy.as_ref()) {
            args.push(format!("--proxy={proxy}"));
        }
        let target = if login.is_empty() {
            host.hostname.clone()
        } else {
            format!("{}@{}", login, host.hostname)
        };

        args.push(target);
        args
    }

    fn teleport_relogin<B: Backend<Error: Send + Sync + 'static>>(&mut self, terminal: &mut Terminal<B>) -> Result<()> {
        let tp = match self.config.teleport.clone() {
            Some(t) if t.enabled => t,
            _ => return Ok(()),
        };

        let binary = tp.tsh_binary.clone()
            .or_else(find_tsh_binary)
            .unwrap_or_else(|| "tsh".to_string());

        disable_raw_mode()?;
        execute!(std::io::stdout(), LeaveAlternateScreen, DisableMouseCapture)?;
        terminal.show_cursor()?;

        println!("\r\n\x1b[1;36mLogging in to Teleport...\x1b[0m\r\n");

        let mut login_args = vec!["login".to_string()];
        if let Some(proxy) = &tp.proxy {
            login_args.push(format!("--proxy={}", proxy));
        }
        if let Some(user) = &tp.username {
            login_args.push(format!("--user={}", user));
        }
        let status = Command::new(&binary).args(&login_args).status();

        let authenticated = status.as_ref().is_ok_and(|s| s.success());
        match status {
            Ok(s) if s.success() => {
                println!("\r\n\x1b[32m✓ Logged in — reloading Teleport hosts...\x1b[0m\r\n");
            }
            _ => {
                println!("\r\n\x1b[31m✗ Login failed or cancelled.\x1b[0m\r\n");
                println!("\x1b[2m[Press Enter to return to sojourn]\x1b[0m");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
        }

        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        terminal.clear()?;

        // Reload Teleport inventory
        let inv = TeleportInventory { tsh_binary: binary, proxy: tp.proxy.clone() };
        if let Some(session) = authenticated.then(|| inv.session().ok().flatten()).flatten() {
            // Selection keys are inventory indices, invalid after replacing hosts.
            self.multi_selected.clear();
            self.teleport_logins = session.logins;
            self.teleport_expires = session.expires;
            self.hosts.retain(|h| h.source != "teleport");
            match inv.load() {
                Ok(mut hosts) => {
                    apply_config(&mut hosts, &self.config);
                    self.hosts.extend(clean_hosts(hosts));
                    self.status = Some(format!(
                        "Teleport: loaded {} host(s)",
                        self.hosts.iter().filter(|h| h.source == "teleport").count()
                    ));
                }
                Err(e) => self.status = Some(format!("Teleport: {}", e)),
            }
            self.update_filter();
        } else {
            self.status = Some("Teleport: login failed or cancelled".into());
        }

        Ok(())
    }

    fn open_config_in_editor<B: Backend<Error: Send + Sync + 'static>>(&mut self, terminal: &mut Terminal<B>) -> Result<()> {
        let home = dirs::home_dir().unwrap_or_default();
        let config_path = home.join(".config/sojourn/config.toml");

        if !config_path.exists() {
            self.status = Some("No config file found. Run `sojourn setup` first.".into());
            return Ok(());
        }

        let editor = std::env::var("EDITOR")
            .or_else(|_| std::env::var("VISUAL"))
            .unwrap_or_else(|_| "vi".into());

        disable_raw_mode()?;
        execute!(std::io::stdout(), LeaveAlternateScreen, DisableMouseCapture)?;
        terminal.show_cursor()?;

        Command::new(&editor)
            .arg(config_path)
            .status()
            .ok();

        self.refresh()?;

        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        terminal.clear()?;

        Ok(())
    }
}

/// Remove noise entries and deduplicate hosts after loading all inventories.
// Apply jump host rules, the default user and saved overrides.
fn apply_config(hosts: &mut [Host], config: &Config) {
    // Compile each glob once per load, not once per host.
    let rules: Vec<_> = config.jump_hosts.iter().filter_map(|rule| {
        let pattern = regex::escape(&rule.host_pattern).replace(r"\*", ".*").replace(r"\?", ".");
        regex::Regex::new(&format!("^{pattern}$")).ok().map(|re| (re, rule))
    }).collect();

    for host in hosts {
        if host.jump_host.is_none() {
            if let Some((_, rule)) = rules.iter().find(|(re, _)| re.is_match(&host.hostname)) {
                // tsh routes Teleport hosts itself; only the rule's user applies to them.
                if host.source != "teleport" {
                    host.jump_host = Some(rule.jump_host.clone());
                }
                if host.user.is_none() {
                    host.user = rule.user.clone();
                }
            }
        }
        if host.user.is_none() {
            host.user = config.settings.default_user.clone();
        }

        // Per-host overrides saved via the TUI editor or written by hand.
        if let Some(ov) = config.host_overrides.iter().find(|o| o.hostname == host.hostname) {
            if let Some(u) = &ov.user      { host.user      = Some(u.clone()); }
            if let Some(a) = &ov.alias     { host.alias     = Some(a.clone()); }
            if let Some(l) = &ov.label     { host.label     = Some(l.clone()); }
            if let Some(j) = &ov.jump_host { host.jump_host = Some(j.clone()); }
        }
    }
}

fn clean_hosts(hosts: Vec<crate::inventory::Host>) -> Vec<crate::inventory::Host> {
    use std::collections::HashSet;

    // Hostnames/IPs that are never useful
    const NOISE: &[&str] = &[
        "127.0.0.1", "::1", "localhost", "localhost.localdomain",
        "0.0.0.0", "255.255.255.255",
    ];

    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(hosts.len());

    for host in hosts {
        // ssh would read these as options (e.g. -oProxyCommand=...), not a destination.
        if host.hostname.starts_with('-') || host.connect_target().starts_with('-') { continue; }
        // Drop loopback / wildcard / obviously useless entries
        let hostname_lc = host.hostname.to_lowercase();
        if NOISE.contains(&hostname_lc.as_str()) { continue; }
        if let Some(ip) = &host.ip {
            if NOISE.contains(&ip.as_str()) { continue; }
        }

        // Drop wildcard SSH config patterns (Host * or Host *.example.com)
        if host.hostname.contains('*') || host.hostname.contains('?') { continue; }

        // Teleport hosts are validated by tsh — never filter them out
        if host.source == "teleport" {
            if !seen.insert(format!("teleport|{}", host.hostname)) { continue; }
            out.push(host);
            continue;
        }

        // Drop entries that are just a bare hostname with no IP and no useful info —
        // keep them only if they have at least a port, user, jump, or look like an FQDN/IP
        let has_useful_addr = host.ip.is_some()
            || host.port.is_some()
            || host.jump_host.is_some()
            || host.user.is_some()
            || host.hostname.contains('.')
            || host.hostname.parse::<std::net::IpAddr>().is_ok();
        if !has_useful_addr { continue; }

        // Dedup key: prefer ip over hostname to catch same host under different names
        let dedup_key = format!(
            "{}|{}",
            host.ip.as_deref().unwrap_or(&host.hostname),
            host.user.as_deref().unwrap_or("")
        );
        if !seen.insert(dedup_key) { continue; }

        out.push(host);
    }

    out
}
