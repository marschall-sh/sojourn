use super::*;

fn key(a: &mut App, code: KeyCode, mods: KeyModifiers) {
    let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    a.handle_key(event::KeyEvent::new(code, mods), &mut term)
        .unwrap();
}

#[test]
fn navigation_keeps_search_editable_and_tab_preserves_focus() {
    let mut a = app();
    a.hosts = vec![host("web-a"), host("web-b")];
    a.update_filter();
    for code in [KeyCode::Char('w'), KeyCode::Down, KeyCode::Char('e')] {
        key(&mut a, code, KeyModifiers::NONE);
    }
    assert_eq!(a.query, "we");
    assert_eq!(a.mode, Mode::Search);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::Navigate);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::Search);
    assert_eq!(a.list_cursor, 1);
}

#[test]
fn copy_asks_for_teleport_login_without_connecting() {
    let mut a = app();
    a.hosts = vec![Host {
        source: "teleport".into(),
        ..host("web")
    }];
    a.teleport_logins = vec!["ops".into(), "root".into()];
    a.update_filter();
    key(&mut a, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(a.mode, Mode::TeleportLoginPick);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::Search);
    assert_eq!(a.query, "");
}

fn host(name: &str) -> Host {
    Host {
        hostname: name.into(),
        source: "fixture".into(),
        ..Host::default()
    }
}

fn app() -> App {
    App::new(
        Config {
            inventory: vec![],
            ..Config::default()
        },
        String::new(),
    )
    .unwrap()
}

#[test]
fn favorites_precede_recent_and_keep_focused_identity() {
    let mut a = app();
    a.hosts = vec![host("alpha"), host("beta"), host("gamma")];
    a.update_filter();
    a.record_success(&host("beta"));
    a.list_cursor = 2;
    key(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert_eq!(a.list_cursor, 0);
    assert_eq!(a.selected_host().unwrap().hostname, "gamma");
    assert_eq!(a.filtered[1].0, 1);
    assert!(a.is_favorite(a.selected_host().unwrap()));
    a.query = "alpha".into();
    a.update_filter();
    assert_eq!(a.filtered.len(), 1);
    assert_eq!(a.selected_host().unwrap().hostname, "alpha");
}

#[test]
fn history_setting_disables_recording() {
    let mut a = app();
    a.config.settings.history = false;
    a.hosts = vec![host("alpha"), host("beta")];
    a.record_success(&host("beta"));
    a.update_filter();
    assert_eq!(a.filtered[0].0, 0);
}

#[test]
fn refresh_cannot_silently_replace_a_connection_target() {
    let mut a = app();
    a.hosts = vec![host("old")];
    a.update_filter();
    // A missing guard would open the picker rather than invoke a real SSH client.
    a.apply_batch(Batch {
        hosts: vec![Host {
            source: "teleport".into(),
            ..host("new")
        }],
        logins: vec!["ops".into(), "root".into()],
        finished: true,
        ..Batch::default()
    });
    assert!(a.focus_changed);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.focus_changed);
    assert!(a.status.as_deref().unwrap().contains("new"));
}

#[test]
fn late_teleport_results_preserve_search_and_local_focus() {
    let mut a = app();
    a.query = "web".into();
    a.hosts.push(host("web-prod"));
    a.update_filter();
    a.multi_selected.insert(0);
    a.apply_batch(Batch {
        activity: None,
        expires: None,
        hosts: vec![Host {
            source: "teleport".into(),
            ..host("web")
        }],
        remote_only: true,
        logins: vec!["ops".into()],
        status: None,
        finished: true,
    });
    assert_eq!(a.query, "web");
    assert_eq!(a.filtered.len(), 2);
    assert_eq!(a.selected_host().unwrap().hostname, "web-prod");
    assert!(a.multi_selected.contains(&0));
}

#[cfg(unix)]
#[test]
fn teleport_hosts_keep_default_user_and_overrides() {
    use crate::config::{HostOverride, JumpHostRule, TeleportConfig};
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("sojourn-tp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tsh = dir.join("tsh");
    std::fs::write(
        &tsh,
        "#!/bin/sh\nif [ \"$1\" = status ]; then echo '{}'; else echo '[{\"spec\":{\"hostname\":\"db\"}},{\"spec\":{\"hostname\":\"web\"}},{\"spec\":{\"hostname\":\"prod-api\"}}]'; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&tsh, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut config = Config {
        inventory: vec![],
        teleport: Some(TeleportConfig {
            enabled: true,
            tsh_binary: Some(tsh.display().to_string()),
            ..Default::default()
        }),
        host_overrides: vec![HostOverride {
            hostname: "db".into(),
            user: Some("postgres".into()),
            alias: Some("main-db".into()),
            label: Some("primary".into()),
            jump_host: None,
        }],
        jump_hosts: vec![JumpHostRule {
            host_pattern: "prod-*".into(),
            jump_host: "bastion".into(),
            user: Some("ops".into()),
        }],
        ..Config::default()
    };
    config.settings.default_user = Some("deploy".into());
    let mut batch = Batch::default();
    batch.load_teleport(&config);
    std::fs::remove_dir_all(dir).unwrap();

    let get = |name: &str| batch.hosts.iter().find(|h| h.hostname == name).unwrap();
    assert_eq!(get("db").user.as_deref(), Some("postgres"));
    assert_eq!(get("db").alias.as_deref(), Some("main-db"));
    assert_eq!(get("db").label.as_deref(), Some("primary"));
    assert_eq!(get("web").user.as_deref(), Some("deploy"));
    assert_eq!(get("prod-api").user.as_deref(), Some("ops"));
    assert_eq!(get("prod-api").jump_host, None);
}

#[test]
fn login_picker_starts_on_the_last_successful_login() {
    let mut a = app();
    a.hosts = vec![Host { source: "teleport".into(), ..host("web") }];
    a.teleport_logins = vec!["ops".into(), "root".into()];
    a.update_filter();
    a.record_login(&a.hosts[0].clone(), "root");
    key(&mut a, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(a.login_pick.as_ref().unwrap().cursor, 1);
}

fn mark(a: &mut App, names: &[&str]) {
    for name in names {
        let i = a.hosts.iter().position(|h| h.hostname == *name).unwrap();
        a.multi_selected.insert(i);
    }
}

#[test]
fn marked_hosts_open_only_after_confirmation_listing_hidden_targets() {
    let mut a = app();
    a.tmux = true;
    a.hosts = vec![host("alpha"), host("beta"), host("gamma")];
    a.update_filter();
    mark(&mut a, &["gamma", "alpha"]);
    a.query = "alpha".into();
    a.update_filter(); // gamma is now hidden but still marked
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::ConfirmLaunch);
    let names: Vec<_> = a.launch.as_ref().unwrap().targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["alpha", "gamma"]);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::Search);
    assert!(a.launch.is_none());
    assert_eq!(a.multi_selected.len(), 2);
}

#[test]
fn marked_hosts_outside_tmux_open_nothing() {
    let mut a = app();
    a.tmux = false;
    a.hosts = vec![host("alpha"), host("beta")];
    a.update_filter();
    mark(&mut a, &["alpha", "beta"]);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.mode, Mode::Search);
    assert!(a.launch.is_none());
    assert!(a.status.as_deref().unwrap().contains("tmux"));
}

#[test]
fn batch_uses_remembered_teleport_login_or_refuses_to_guess() {
    let mut a = app();
    a.tmux = true;
    let tp = |name: &str| Host { source: "teleport".into(), ..host(name) };
    a.hosts = vec![tp("web"), tp("db")];
    a.teleport_logins = vec!["ops".into(), "root".into()];
    a.update_filter();
    mark(&mut a, &["web", "db"]);
    a.record_login(&tp("web"), "root");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_ne!(a.mode, Mode::ConfirmLaunch);
    assert!(a.status.as_deref().unwrap().contains("db"));
    a.record_login(&tp("db"), "ops");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let cmds: Vec<_> = a.launch.as_ref().unwrap().targets.iter().map(|t| t.command.clone()).collect();
    assert!(cmds.iter().any(|c| c.ends_with("ops@db")), "{cmds:?}");
    assert!(cmds.iter().any(|c| c.ends_with("root@web")), "{cmds:?}");
}

#[test]
fn tmux_receives_one_quoted_command_per_window() {
    let l = Launch { name: "db prod".into(), command: "ssh 'a b'".into() };
    assert_eq!(tmux_args(&l), ["new-window", "-d", "-n", "db prod", "ssh 'a b'"]);
}

#[test]
fn hosts_that_would_become_ssh_options_are_dropped() {
    let evil = [
        host("-oProxyCommand=touch /tmp/pwned"),
        Host { ip: Some("-oProxyCommand=x".into()), ..host("ok-name") },
        Host { user: Some("-x".into()), ..host("ok-name2") },
    ];
    let mut kept = clean_hosts(evil.to_vec());
    kept.extend(clean_hosts(vec![Host { ip: Some("10.0.0.1".into()), ..host("fine") }]));
    let names: Vec<_> = kept.iter().map(|h| h.hostname.as_str()).collect();
    assert_eq!(names, ["fine"]);
}
