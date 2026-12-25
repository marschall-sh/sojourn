use super::*;
use crate::app::SourceFilter;
use crate::config::{Config, TeleportConfig};
use crate::inventory::Host;
use ratatui::{backend::TestBackend, Terminal};

fn fixture() -> App {
    let mut app = App::new(
        Config {
            inventory: vec![],
            ..Config::default()
        },
        String::new(),
    )
    .unwrap();
    app.hosts.push(Host {
        hostname: "web-prod".into(),
        ip: Some("192.168.100.123".into()),
        user: None,
        source: "hosts.yml".into(),
        port: None,
        jump_host: None,
        identity_file: None,
        groups: vec![],
        tags: Default::default(),
        alias: None,
        label: None,
    });
    app.mode = Mode::Navigate;
    app.update_filter();
    app
}

fn screen(app: &mut App, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|f| render(f, app)).unwrap();
    term.backend()
        .buffer()
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn large_terminal_can_draw_and_resize_across_65535_cells() {
    let mut app = fixture();
    let mut term = Terminal::new(TestBackend::new(640, 180)).unwrap();
    for (width, height) in [(640, 180), (80, 24), (512, 128), (768, 216)] {
        term.backend_mut().resize(width, height);
        term.draw(|f| render(f, &mut app)).unwrap();
        let buffer = term.backend().buffer();
        assert_eq!(
            buffer.content.len(),
            usize::from(width) * usize::from(height)
        );
        let footer: String = buffer
            .content
            .iter()
            .rev()
            .take(width.into())
            .rev()
            .map(|c| c.symbol())
            .collect();
        assert!(footer.contains("Enter"), "{width}x{height}: {footer}");
    }
}

#[test]
fn ssh_only_has_no_plugin_controls() {
    let mut app = fixture();
    for config in [None, Some(TeleportConfig::default())] {
        app.config.teleport = config;
        app.cycle_source_filter();
        assert_eq!(app.source_filter, SourceFilter::All);
        for mode in [Mode::Navigate, Mode::Search, Mode::Help] {
            app.mode = mode;
            let text = screen(&mut app, 160, 32).to_lowercase();
            for hint in ["teleport", "tsh", "f filter", "f source"] {
                assert!(!text.contains(hint), "{text}");
            }
        }
    }
}

#[test]
fn compact_list_keeps_address_and_selection_visible() {
    let mut app = fixture();
    app.toggle_multi_select();
    for (w, h) in [(60, 15), (80, 24), (120, 30), (160, 48)] {
        let text = screen(&mut app, w, h);
        assert!(
            text.contains("192.168.100.123") && text.contains("▎●"),
            "{text}"
        );
        assert_eq!(text.contains("DETAILS"), w >= 90);
    }
}

#[test]
fn mixed_inventory_distinguishes_login_identity_and_source() {
    let mut app = fixture();
    app.config.teleport = Some(TeleportConfig {
        enabled: true,
        username: Some("person@example.org".into()),
        proxy: Some("gate.test".into()),
        tsh_binary: None,
    });
    let mut tp = app.hosts[0].clone();
    tp.source = "teleport".into();
    app.hosts.push(tp);
    app.teleport_logins = vec!["ops".into(), "root".into()];
    app.update_filter();
    let text = screen(&mut app, 80, 24);
    assert!(text.contains("SSH") && text.contains("Teleport"), "{text}");
    app.cycle_source_filter();
    app.cycle_source_filter();
    assert_eq!(app.filtered.len(), 1);
    assert_eq!(
        app.tsh_args(app.selected_host().unwrap(), "ops"),
        ["ssh", "--proxy=gate.test", "ops@web-prod"]
    );
    let text = screen(&mut app, 120, 24);
    for value in [
        "person@example.org",
        "gate.test",
        "ops, root",
        "<login>@web-prod",
        "e to change",
    ] {
        assert!(text.contains(value), "{text}");
    }
}

#[test]
fn login_picker_keeps_focused_login_visible_on_short_screens() {
    let mut app = fixture();
    app.mode = Mode::TeleportLoginPick;
    app.login_pick = Some(crate::app::LoginPickState {
        copy_only: false,
        return_mode: Mode::Navigate,
        host: app.hosts[0].clone(),
        logins: (0..20).map(|i| format!("ops-{i}")).collect(),
        cursor: 19,
    });
    let text = screen(&mut app, 60, 15);
    assert!(
        text.contains("web-prod") && text.contains("▶ ops-19"),
        "{text}"
    );
}

#[test]
fn narrow_details_and_resize_preserve_focus() {
    let mut app = fixture();
    app.mode = Mode::Details;
    for (w, h) in [(12, 4), (32, 6), (60, 15), (120, 30)] {
        let text = screen(&mut app, w, h);
        if w >= 60 {
            assert!(
                text.contains("DETAILS") && text.contains("web-prod"),
                "{text}"
            );
        }
        assert_eq!(app.selected_host().unwrap().hostname, "web-prod");
    }
}

#[test]
fn missing_tsh_does_not_claim_session_expired() {
    let mut app = App::new(
        Config {
            inventory: vec![],
            teleport: Some(TeleportConfig {
                enabled: true,
                tsh_binary: Some("/nonexistent/sojourn-test-tsh".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        String::new(),
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.loading() {
        assert!(std::time::Instant::now() < deadline);
        app.poll_inventory();
        std::thread::yield_now();
    }
    let text = screen(&mut app, 80, 24);
    assert!(
        text.contains("tsh unavailable") && !text.contains("expired"),
        "{text}"
    );
}
