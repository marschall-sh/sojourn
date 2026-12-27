//! Invariants under random input. Keys that spawn processes, write config or
//! touch the clipboard (Enter, c, l, Ctrl+R/Y) are deliberately excluded.
use super::*;
use proptest::prelude::*;
use ratatui::backend::TestBackend;

fn app() -> App {
    App::new(Config { inventory: vec![], ..Config::default() }, String::new()).unwrap()
}

fn host() -> impl Strategy<Value = Host> {
    (
        "[-a-zA-Z0-9.:_ é界🙂\u{301}]{0,14}",
        proptest::option::of("[-0-9a-f.:]{1,15}"),
        proptest::option::of("[-a-z]{1,6}"),
        any::<bool>(),
        proptest::collection::vec("[a-z]{1,5}", 0..3),
    )
        .prop_map(|(hostname, ip, user, teleport, groups)| Host {
            hostname,
            ip,
            user,
            groups,
            source: if teleport { "teleport".into() } else { "hosts.yml".into() },
            ..Host::default()
        })
}

#[derive(Debug, Clone)]
enum Step {
    Key(KeyCode, KeyModifiers),
    Load(Vec<Host>, bool),
}

fn step() -> impl Strategy<Value = Step> {
    use KeyCode::*;
    let none = KeyModifiers::NONE;
    let ctrl = KeyModifiers::CONTROL;
    let key = prop_oneof![
        Just((Up, none)), Just((Down, none)), Just((PageUp, none)), Just((PageDown, none)),
        Just((Backspace, none)), Just((Esc, none)), Just((Tab, none)), Just((Char(' '), none)),
        Just((Char('a'), ctrl)), Just((Char('d'), ctrl)), Just((Char('u'), ctrl)), Just((Char('f'), ctrl)),
        "[abd-km-z0-9:!/? ]".prop_map(move |s| (Char(s.chars().next().unwrap()), none)),
    ];
    prop_oneof![
        8 => key.prop_map(|(c, m)| Step::Key(c, m)),
        1 => (proptest::collection::vec(host(), 0..6), any::<bool>()).prop_map(|(h, r)| Step::Load(h, r)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn navigation_selection_and_rendering_stay_consistent(
        steps in proptest::collection::vec(step(), 1..40),
        width in 1u16..260,
        height in 1u16..90,
    ) {
        let mut a = app();
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        for s in steps {
            let focus = a.selected_host().map(|h| Target::new(h, &a.config));
            match s {
                Step::Key(code, mods) => a.handle_key(event::KeyEvent::new(code, mods), &mut term).unwrap(),
                Step::Load(hosts, remote_only) => {
                    a.apply_batch(Batch { hosts, remote_only, finished: true, ..Batch::default() });
                    if remote_only && focus.is_some() {
                        // Appending results must never move the cursor to another host.
                        prop_assert_eq!(a.selected_host().map(|h| Target::new(h, &a.config)), focus);
                    }
                }
            }
            prop_assert!(a.filtered.iter().all(|&(i, _)| i < a.hosts.len()));
            prop_assert!(a.multi_selected.iter().all(|&i| i < a.hosts.len()));
            prop_assert!(a.list_cursor < a.filtered.len().max(1));
            if let Some(l) = &a.launch {
                prop_assert_eq!(l.targets.len(), a.multi_selected.len());
            }
            term.draw(|f| ui::render(f, &mut a)).unwrap();
        }
    }

    #[test]
    fn no_kept_host_produces_an_option_like_target(hosts in proptest::collection::vec(host(), 0..8)) {
        let a = app();
        for h in clean_hosts(hosts) {
            prop_assert!(!a.ssh_args(&h).last().unwrap().starts_with('-'), "{:?}", h);
            for login in ["", "ops"] {
                prop_assert!(!a.tsh_args(&h, login).last().unwrap().starts_with('-'), "{:?}", h);
            }
        }
    }
}
