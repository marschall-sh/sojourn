use super::{Host, InventorySource};
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::process::Command;

#[derive(Debug, Default, Clone)]
pub struct Session {
    pub logins: Vec<String>,
    /// Certificate expiry as Unix seconds, when tsh reports it.
    pub expires: Option<i64>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn remaining(expires: i64, now: i64) -> String {
    let left = expires - now;
    match (left / 3600, left % 3600 / 60) {
        _ if left <= 0 => "expired".into(),
        (0, m) => format!("expires in {m}m"),
        (h, m) => format!("expires in {h}h {m}m"),
    }
}

/// Just enough RFC 3339 for `tsh status`, to avoid a date library.
fn parse_rfc3339(s: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| s.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let time = num(11..13)? * 3600 + num(14..16)? * 60 + num(17..19)?;
    let zone = s.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = if zone == "Z" {
        0
    } else {
        let sign = match zone.get(..1)? {
            "+" => 1,
            "-" => -1,
            _ => return None,
        };
        sign * (zone.get(1..3)?.parse::<i64>().ok()? * 3600 + zone.get(4..6)?.parse::<i64>().ok()? * 60)
    };
    // Days since 1970-01-01 (proleptic Gregorian, March-based years).
    let y = if month <= 2 { year - 1 } else { year };
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = y.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + time - offset)
}

pub struct TeleportInventory {
    pub tsh_binary: String,
    pub proxy: Option<String>,
}

/// Finds the tsh binary, checking common install locations before $PATH.
pub fn find_tsh_binary() -> Option<String> {
    let candidates = [
        "/usr/local/bin/tsh",
        "/usr/bin/tsh",
        "/opt/homebrew/bin/tsh",
        "/opt/homebrew/sbin/tsh",
        "/home/linuxbrew/.linuxbrew/bin/tsh",
    ];

    for path in &candidates {
        if std::path::Path::new(path).exists() {
            return Some(path.to_string());
        }
    }

    // Fall back to PATH lookup
    which_tsh()
}

fn which_tsh() -> Option<String> {
    Command::new("which")
        .arg("tsh")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl TeleportInventory {
    fn tsh_args(&self, subcommand: &str) -> Vec<String> {
        let mut args = vec![subcommand.to_string()];
        if let Some(proxy) = &self.proxy {
            args.push(format!("--proxy={}", proxy));
        }
        args
    }

    /// Distinguish an unavailable client from a logged-out session.
    pub fn session(&self) -> std::io::Result<Option<Session>> {
        let output = Command::new(&self.tsh_binary)
            .args(self.tsh_args("status"))
            .arg("--format=json")
            .output()?;
        Ok(output.status.success().then(|| {
            let json = String::from_utf8_lossy(&output.stdout);
            Session {
                logins: parse_tsh_logins(&json),
                expires: serde_json::from_str::<serde_json::Value>(json.trim())
                    .ok()
                    .and_then(|v| v["active"]["valid_until"].as_str().and_then(parse_rfc3339)),
            }
        }))
    }

    pub fn is_logged_in(&self) -> bool {
        matches!(self.session(), Ok(Some(_)))
    }
}

impl InventorySource for TeleportInventory {
    fn load(&self) -> Result<Vec<Host>> {
        let mut args = self.tsh_args("ls");
        args.push("--format=json".to_string());

        let output = Command::new(&self.tsh_binary)
            .args(&args)
            .output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("tsh ls failed: {}", stderr.trim());
        }

        let json = String::from_utf8_lossy(&output.stdout);
        parse_tsh_ls(&json)
    }
}

fn parse_tsh_logins(json: &str) -> Vec<String> {
    let v: serde_json::Value = match serde_json::from_str(json.trim()) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    // SSH logins live in active.traits.logins.
    // active.logins is the Teleport identity username, not SSH roles — skip it.
    let logins = v["active"]["traits"]["logins"]
        .as_array()
        .or_else(|| v["active"]["logins"].as_array());
    match logins {
        Some(arr) => arr.iter()
            .filter_map(|l| l.as_str())
            .filter(|s| !s.starts_with('-'))
            .map(|s| s.to_string())
            .collect(),
        None => Vec::new(),
    }
}

fn parse_tsh_ls(json: &str) -> Result<Vec<Host>> {
    let nodes: Vec<serde_json::Value> = serde_json::from_str(json.trim())?;
    let mut hosts = Vec::new();

    for node in nodes {
        let hostname = node["spec"]["hostname"]
            .as_str()
            .or_else(|| node["metadata"]["name"].as_str())
            .unwrap_or("")
            .to_string();

        if hostname.is_empty() {
            continue;
        }

        let addr = node["spec"]["addr"].as_str().unwrap_or("").to_string();
        let ip = if addr.is_empty() {
            None
        } else {
            Some(addr.split(':').next().unwrap_or(&addr).to_string())
        };

        let mut tags: HashMap<String, String> = HashMap::new();
        if let Some(label_map) = node["metadata"]["labels"].as_object() {
            for (k, v) in label_map {
                if let Some(val) = v.as_str() {
                    tags.insert(k.clone(), val.to_string());
                }
            }
        }

        hosts.push(Host {
            hostname: hostname.clone(),
            ip,
            user: None,
            port: None,
            identity_file: None,
            jump_host: None,
            groups: vec![],
            source: "teleport".to_string(),
            tags,
            label: None,
            alias: None,
        });
    }

    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_session_expiry_with_and_without_offset() {
        assert_eq!(parse_rfc3339("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(parse_rfc3339("2026-01-01T12:30:00+01:00"), Some(1_767_267_000));
        assert_eq!(parse_rfc3339("2026-01-01T09:00:00.123456-02:30"), Some(1_767_267_000));
        assert_eq!(parse_rfc3339("soon"), None);
    }

    #[test]
    fn formats_remaining_time() {
        assert_eq!(remaining(3 * 3600 + 24 * 60 + 5, 0), "expires in 3h 24m");
        assert_eq!(remaining(600, 0), "expires in 10m");
        assert_eq!(remaining(5, 10), "expired");
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn any_status_text_is_safe(s in "\\PC{0,40}") {
            let _ = parse_rfc3339(&s);
            prop_assert!(parse_tsh_logins(&s).iter().all(|l| !l.starts_with('-')));
        }
    }

    #[test]
    fn option_like_logins_are_ignored() {
        let json = r#"{"active":{"traits":{"logins":["ops","-oProxyCommand=x"]}}}"#;
        assert_eq!(parse_tsh_logins(json), ["ops"]);
    }
}
