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
