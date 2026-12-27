use std::io::Write;
use std::process::{Command, Stdio};

// Quote for pasting in a POSIX shell. Never invoke a shell to copy the text.
pub fn command(binary: &str, args: &[String]) -> String {
    std::iter::once(binary)
        .chain(args.iter().map(String::as_str))
        .map(|s| {
            if !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b))
            {
                s.to_string()
            } else {
                format!("'{}'", s.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn send(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut pipe| pipe.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && wrote
}

pub fn copy(text: &str) -> Result<(), &'static str> {
    if text.chars().any(char::is_control) {
        return Err("Cannot copy control characters");
    }
    #[cfg(target_os = "macos")]
    return send("/usr/bin/pbcopy", &[], text)
        .then_some(())
        .ok_or("pbcopy failed");
    #[cfg(not(target_os = "macos"))]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && send("wl-copy", &[], text) {
            return Ok(());
        }
        if std::env::var_os("DISPLAY").is_some()
            && (send("xclip", &["-selection", "clipboard"], text)
                || send("xsel", &["--clipboard", "--input"], text))
        {
            return Ok(());
        }
        Err("Clipboard unavailable: install wl-copy, xclip or xsel")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quotes_arguments_without_shell_expansion() {
        assert_eq!(
            command(
                "ssh",
                &[
                    "-i".into(),
                    "a b'c".into(),
                    "$(id)".into(),
                    "ops@web".into()
                ]
            ),
            "ssh -i 'a b'\\''c' '$(id)' ops@web"
        );
        assert!(copy("ssh host\nother").is_err());
        assert!(!send("/nonexistent/clipboard", &[], "x"));
    }

    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn quoted_commands_survive_a_real_shell(args in proptest::collection::vec("[^\u{0}]{0,12}", 1..5)) {
            let mut all = vec!["%s\\0".to_string()];
            all.extend(args.clone());
            let out = std::process::Command::new("sh").arg("-c").arg(command("printf", &all)).output().unwrap();
            prop_assert!(out.status.success());
            let got: Vec<String> = String::from_utf8(out.stdout).unwrap().split_terminator('\0').map(String::from).collect();
            prop_assert_eq!(got, args);
        }
    }
}
