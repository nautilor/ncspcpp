//! Desktop reminders (org.freedesktop.Notifications) about the Soloist build expiring.
//!
//! Soloist builds stop working 90 days after their build date. `soloist --version` prints the
//! build timestamp, so the expiry can be computed without parsing logs.

use crate::app::Msg;
use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::UnboundedSender;
use zbus::zvariant::Value;

const LIFETIME_SECS: i64 = 90 * 86_400;
const DOCS_URL: &str = "https://developer.spotify.com/documentation/soloist";
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

pub struct Notice {
    pub summary: String,
    pub body: String,
    pub critical: bool,
}

/// `soloist 2.0.0.1 build 1796303251 (20261203) ...` -> 1796303251
pub fn parse_build_ts(version_output: &str) -> Option<i64> {
    let mut words = version_output.split_whitespace();
    while let Some(w) = words.next() {
        if w == "build" {
            return words.next()?.parse().ok();
        }
    }
    None
}

/// Civil date (UTC) of a unix timestamp, as YYYY-MM-DD.
pub fn ymd(ts: i64) -> String {
    let z = ts.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The reminder to show now, or None when the build is still comfortably valid.
pub fn notice(build_ts: i64, now: i64, warn_days: u32, binary: &str) -> Option<Notice> {
    let expires = build_ts + LIFETIME_SECS;
    let left = expires - now;
    let date = ymd(expires);
    if left <= 0 {
        return Some(Notice {
            summary: "Soloist has expired".into(),
            body: format!(
                "This Soloist build stopped working on {date}, so ncspcpp cannot play anything. \
                 Download a fresh build and replace {binary}. Your pairing and API key stay valid.\n{DOCS_URL}"
            ),
            critical: true,
        });
    }
    let days = (left + 86_399) / 86_400;
    if days > i64::from(warn_days) {
        return None;
    }
    let summary = match days {
        1 => "Soloist expires in less than a day".to_string(),
        n => format!("Soloist expires in {n} days"),
    };
    Some(Notice {
        summary,
        body: format!(
            "This Soloist build stops working on {date}. Download a fresh build and replace {binary} \
             before then. Your pairing and API key stay valid.\n{DOCS_URL}"
        ),
        critical: false,
    })
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

async fn build_ts(binary: &str) -> Result<i64> {
    let path = crate::config::expand_tilde(binary);
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new(&path).arg("--version").kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| anyhow!("`{} --version` timed out", path.display()))?
    .with_context(|| format!("running {} --version", path.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_build_ts(&text).ok_or_else(|| anyhow!("no build timestamp in `{}` output", path.display()))
}

async fn send(n: &Notice) -> Result<()> {
    let conn = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    hints.insert("urgency", Value::U8(if n.critical { 2 } else { 1 }));
    // 0 = stays until dismissed (critical), -1 = server default.
    let timeout: i32 = if n.critical { 0 } else { -1 };
    proxy
        .call_method(
            "Notify",
            &("ncspcpp", 0u32, "dialog-warning", n.summary.as_str(), n.body.as_str(), Vec::<&str>::new(), hints, timeout),
        )
        .await?;
    Ok(())
}

/// At most one reminder per calendar day, remembered across restarts.
fn already_notified_today(today: &str) -> bool {
    crate::config::data_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join("expiry_notified")).ok())
        .map(|s| s.trim() == today)
        .unwrap_or(false)
}

fn mark_notified(today: &str) {
    if let Ok(d) = crate::config::data_dir() {
        let _ = std::fs::write(d.join("expiry_notified"), today);
    }
}

pub async fn watch(binary: String, warn_days: u32, tx: UnboundedSender<Msg>) {
    let mut reported_error = false;
    loop {
        match build_ts(&binary).await {
            Ok(ts) => {
                let now = now_secs();
                let today = ymd(now);
                if let Some(n) = notice(ts, now, warn_days, &binary) {
                    if !already_notified_today(&today) {
                        match send(&n).await {
                            Ok(()) => mark_notified(&today),
                            Err(e) if !reported_error => {
                                reported_error = true;
                                let _ = tx.send(Msg::Err(format!("expiry notification failed: {e}")));
                            }
                            Err(_) => {}
                        }
                    }
                    // Also tell the user in the client itself.
                    let _ = tx.send(Msg::Info(n.summary));
                }
            }
            Err(e) if !reported_error => {
                reported_error = true;
                let _ = tx.send(Msg::Err(format!("expiry check: {e:#}")));
            }
            Err(_) => {}
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: i64 = 1_796_303_251; // 2026-12-03

    #[test]
    fn parses_version_line() {
        let out = "soloist 2.0.0.1 build 1796303251 (20261203) (g9ed23c064a) (linux/x86_64)";
        assert_eq!(parse_build_ts(out), Some(BUILD));
        assert_eq!(parse_build_ts("nothing here"), None);
    }

    #[test]
    fn dates() {
        assert_eq!(ymd(BUILD), "2026-12-03");
        assert_eq!(ymd(BUILD + LIFETIME_SECS), "2027-03-03");
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(951_782_400), "2000-02-29");
    }

    #[test]
    fn notice_thresholds() {
        let day = 86_400;
        let expiry = BUILD + LIFETIME_SECS;
        assert!(notice(BUILD, BUILD + day, 14, "soloist").is_none());
        let n = notice(BUILD, expiry - 5 * day, 14, "soloist").unwrap();
        assert_eq!(n.summary, "Soloist expires in 5 days");
        assert!(!n.critical && n.body.contains("2027-03-03"));
        assert_eq!(notice(BUILD, expiry - 3600, 14, "soloist").unwrap().summary, "Soloist expires in less than a day");
        let e = notice(BUILD, expiry + 1, 14, "~/.soloist/soloist").unwrap();
        assert!(e.critical);
        assert_eq!(e.summary, "Soloist has expired");
        assert!(e.body.contains("~/.soloist/soloist"));
    }

    /// Shows a real popup: `cargo test -- --ignored send_real_notification`.
    #[tokio::test]
    #[ignore]
    async fn send_real_notification() {
        let n = notice(BUILD, BUILD + LIFETIME_SECS - 3 * 86_400, 14, "~/.soloist/soloist").unwrap();
        send(&n).await.expect("notification daemon rejected the call");
    }
}
