use std::fmt::Write;

use chrono::{DateTime, Datelike, NaiveDateTime, Utc};
use chrono_tz::Europe::Berlin;

use crate::{config::Config, models::{Alert, AlertWithIncident, Incident, Reminder}};

/// Render an [`Alert`] as a Zulip-flavoured Markdown message.
///
/// # Layout
/// ```text
/// {severity_emoji} **{name}** · {status_emoji} {status}
///
/// *{annotations.summary}*               ← if present
///
/// {description}                          ← if present (and different from summary)
///
/// - **Application:** `…`                 ← only shown when present
/// - **Instance:** `…`                    ← only shown when present
/// - **Occurrences:** N
/// - **Assignee:** …
/// - **Reason:** `…`                       ← only shown when present
/// - **Pod:** `…`
/// - **Container:** `…`
/// - **Start time:** `…`              ← European local time (CET/CEST)
/// - **End time:** `…`                ← only shown when present, European local time
///
/// 🔔 [Keep](…) · 📊 [Prometheus](…)  · 📖 [Runbook](…) ← Keep/Runbook only when present
/// ```
///
/// # Zulip message-update strategy (TODO)
/// To avoid flooding the stream with duplicate messages, the Zulip integration
/// should:
/// 1. Send a **new** message the first time an alert fires (identified by its
///    `fingerprint`).
/// 2. On every subsequent update for the same fingerprint, **edit** the
///    existing message via `PATCH /api/v1/messages/{id}` instead of posting a
///    new one.
///
/// This requires maintaining a persistent `fingerprint → zulip_message_id`
/// mapping (e.g. an in-memory `HashMap` wrapped in `Arc<Mutex<…>>`, or an
/// external store such as Redis).
pub fn to_markdown(alert: &Alert, config: &Config) -> String {
    let mut out = String::new();

    // ── Header ────────────────────────────────────────────────────────────────
    writeln!(
        out,
        "{} **{}** · {} {}",
        severity_emoji(&alert.severity),
        alert.name,
        status_emoji(&alert.status),
        alert.status,
    )
    .unwrap();

    // ── Annotations summary (short, italic) ───────────────────────────────────
    if let Some(summary) = &alert.annotations.summary {
        writeln!(out).unwrap();
        writeln!(out, "{}", summary).unwrap();
    }

    // ── Description ───────────────────────────────────────────────────────────
    if let Some(description) = &alert.description {
        let same_as_summary = alert
            .annotations
            .summary
            .as_deref()
            .map(|s| s == description.as_str())
            .unwrap_or(false);

        if !same_as_summary {
            writeln!(out).unwrap();
            writeln!(out, "**Description:** {}", description).unwrap();
        }
    }


    // ── Root cause analysis ───────────────────────────────────────────────────
    if let Some(rca) = &alert.rca_summary {
        writeln!(out).unwrap();
        writeln!(out, "**Root cause analysis:** {}", rca).unwrap();
    }


    // ── Bullet list ───────────────────────────────────────────────────────────
    writeln!(out, "**Details:**").unwrap();

    if let Some(infra) = &alert.labels.infrastructure {
        writeln!(out, "- **Infrastructure:** `{}`", infra).unwrap();
    }
    if let Some(network) = &alert.labels.network {
        writeln!(out, "- **Network:** `{}`", network).unwrap();
    }
    if let Some(ns) = &alert.namespace {
        writeln!(out, "- **Namespace:** `{}`", ns).unwrap();
    }
    if let Some(app) = &alert.labels.app_name {
        writeln!(out, "- **Application:** `{}`", app).unwrap();
    }
    if let Some(instance) = &alert.labels.instance {
        writeln!(out, "- **Instance:** `{}`", instance).unwrap();
    }
    writeln!(out, "- **Occurrences:** {}", alert.firing_counter).unwrap();

    if let Some(assignee) = &alert.assignee {
        writeln!(out, "- **Assignee:** `{}`", assignee).unwrap();
    }

    if let Some(reason) = &alert.labels.reason {
        writeln!(out, "- **Reason:** `{}`", reason).unwrap();
    }
    if let Some(pod) = &alert.labels.pod {
        if !pod.contains("kube-prometheus-stack-prometheus-node-exporter") {
            writeln!(out, "- **Pod:** `{}`", pod).unwrap();
        }
    }
    if let Some(container) = &alert.labels.container {
        writeln!(out, "- **Container:** `{}`", container).unwrap();
    }
    // Only shown when both fields are present AND a Keep URL can be built.
    if let (Some(parent_name), Some(url)) = (
        &alert.correlated_parent_alert,
        alert.correlated_parent_fingerprint.as_deref().and_then(|fp| config.keep_alert_url(fp)),
    ) {
        writeln!(out, "- **Correlated alerts:** [{}]({})", parent_name, url).unwrap();
    }

    if let Some(ts) = parse_datetime_to_local(&alert.effective_started_at()) {
        writeln!(out, "- **Start time:** {}", ts).unwrap();
    }
    if let Some(ref ends_at) = alert.ends_at {
        if let Some(ts) = parse_datetime_to_local(ends_at) {
            writeln!(out, "- **End time:** {}", ts).unwrap();
        }
    }

    // ── Footer links ──────────────────────────────────────────────────────────
    writeln!(out).unwrap();

    let mut footer: Vec<String> = Vec::new();
    if let Some(keep_url) = config.keep_alert_url(&alert.fingerprint) {
        footer.push(format!("🔔 [Keep]({})", keep_url));
    }
    if let Some(ref generator_url) = alert.generator_url {
        footer.push(format!("📊 [Prometheus]({})", generator_url));
    }
    if let Some(runbook_url) = &alert.annotations.runbook_url {
        footer.push(format!("📖 [Runbook]({})", runbook_url));
    }
    if let Some(graylog_url) = build_graylog_url(alert, config) {
        footer.push(format!("🔍 [Graylog]({})", graylog_url));
    }
    writeln!(out, "{}", footer.join(" · ")).unwrap();

    out
}

// ---------------------------------------------------------------------------
// Incident formatter
// ---------------------------------------------------------------------------

/// Render a Keep [`Incident`] as a Zulip-flavoured Markdown message.
///
/// # Layout
/// Topic: `🚨 {topic_name}` (see [`Config::incident_topic`])
///
/// ```text
/// {severity_emoji} **{topic_name}**
///
/// {description}                    ← if present
///
/// **Details:**
/// - **Assignee:** …
/// - **Severity:** …
/// - **Alerts:** N
/// - **Namespace:** `…`              ← only when present
/// - **Linear:** […](…)       ← only when linear_url is present
/// ```
pub fn incident_to_markdown(incident: &Incident, config: &Config) -> String {
    let mut out = String::new();

    let severity = incident.severity.as_deref().unwrap_or("unknown");
    // Keep sends Python enum repr e.g. "IncidentStatus.FIRING" — normalise to "firing".
    let status = incident
        .status
        .as_deref()
        .map(|s| s.split('.').next_back().unwrap_or(s).to_lowercase())
        .unwrap_or_else(|| "unknown".to_string());

    writeln!(out, "{} **{}**", severity_emoji(severity), incident.topic_name).unwrap();

    if let Some(summary) = &incident.description {
        writeln!(out).unwrap();
        writeln!(out, "{}", strip_html(summary)).unwrap();
    }

    writeln!(out).unwrap();
    writeln!(out, "**Details:**").unwrap();

    if let Some(assignee) = &incident.assignee {
        writeln!(out, "- **Assignee:** `{}`", assignee).unwrap();
    }

    writeln!(out, "- **Severity:** `{}`", severity).unwrap();
    writeln!(out, "- **Status:** `{}`", status).unwrap();

    if let Some(count) = incident.alerts_count {
        writeln!(out, "- **Alerts:** `{}`", count).unwrap();
    }

    if let Some(ns) = &incident.namespace {
        writeln!(out, "- **Namespace:** `{}`", ns).unwrap();
    }


    // ── Footer links ──────────────────────────────────────────────────────────
    let mut links: Vec<String> = Vec::new();
    if let Some(url) = &incident.linear_url {
        let label = incident.linear_id.as_deref().unwrap_or("Issue");
        links.push(format!("[{}]({})", label, url));
    }
    if let Some(keep_url) = config.keep_incident_url(&incident.id) {
        links.push(format!("[Keep]({})", keep_url));
    }
    if !links.is_empty() {
        writeln!(out).unwrap();
        writeln!(out, "**Links:** {}", links.join(" · ")).unwrap();
    }

    out
}

// ---------------------------------------------------------------------------
// AlertWithIncident formatter
// ---------------------------------------------------------------------------

/// Render an [`AlertWithIncident`] as a short Zulip-flavoured Markdown line:
/// `{AlertName} - {Description}`, plus a Keep link when configured. Posted
/// into the incident's own topic, which already carries the rest of the context.
pub fn alert_with_incident_to_markdown(awi: &AlertWithIncident, config: &Config) -> String {
    let mut out = match awi.alert.description.as_deref() {
        Some(description) if !description.is_empty() => {
            format!("🔥 {}: {}", awi.alert.name, description)
        }
        _ => format!("🔥 {}", awi.alert.name),
    };

    if let Some(url) = config.keep_alert_url(&awi.alert.fingerprint) {
        out.push_str(&format!(" [View alert]({})", url));
    }

    out
}

// ---------------------------------------------------------------------------
// Reminder formatter
// ---------------------------------------------------------------------------

/// Render a [`Reminder`] (daily digest of open alerts/incidents) as a
/// Zulip-flavoured Markdown bullet list, alerts followed by incidents.
pub fn reminder_to_markdown(reminder: &Reminder, config: &Config) -> String {
    let mut out = String::new();

    writeln!(out, "### Open alerts and incidents in {}", config.environment_name).unwrap();
    writeln!(out).unwrap();

    for alert in &reminder.alerts {
        write!(
            out,
            "- 🔥 {}: {} is opened for {} days and has {} occurrences.",
            sanitize_line(alert.application.as_deref().unwrap_or("—")),
            sanitize_line(&alert.alertname),
            days_opened_cell(&alert.start_time),
            alert.occurrences,
        )
        .unwrap();
        if let Some(url) = config.keep_alert_url(&alert.fingerprint) {
            write!(out, " [View alert]({})", url).unwrap();
        }
        writeln!(out).unwrap();
    }

    for incident in &reminder.incidents {
        write!(
            out,
            "- 🚨 '{}' assigned to {} is opened for {} days and has {} alerts.",
            sanitize_line(&incident.name),
            incident.assignee.as_deref().unwrap_or("—"),
            days_opened_cell(&incident.start_time),
            incident.alerts_count,
        )
        .unwrap();
        if let Some(url) = config.keep_incident_url(&incident.incident_id) {
            write!(out, " [View incident]({})", url).unwrap();
        }
        writeln!(out).unwrap();
    }

    out
}

/// Collapse newlines so a value can't break out of its bullet line.
fn sanitize_line(s: &str) -> String {
    s.replace('\n', " ")
}

/// Render the "Days opened" cell for a `startTime` string — `"3"` when the
/// timestamp parses, `"—"` otherwise.
fn days_opened_cell(start_time: &str) -> String {
    days_since(start_time).map(|d| d.to_string()).unwrap_or_else(|| "—".to_string())
}

// ---------------------------------------------------------------------------
// Graylog URL builder
// ---------------------------------------------------------------------------

/// Build a Graylog deep-link for the alert, or return `None` when:
/// - `GRAYLOG_BASE_URL` is not configured, or
/// - `alert.namespace` or `alert.labels.app_name` is absent.
///
/// URL pattern:
/// `{GRAYLOG_BASE_URL}namespace%3A+%22{ns}%22+AND+label_name%3A+%22{app}%22
///  &rangetype=absolute&from={start_iso}&to={now_iso}`
fn build_graylog_url(alert: &Alert, config: &Config) -> Option<String> {
    if config.graylog_base_url.is_empty() {
        return None;
    }
    let namespace = alert.namespace.as_deref()?;
    let app_name = alert.labels.app_name.as_deref()?;

    let start_iso = parse_datetime_to_iso(&alert.effective_started_at())?;
    let end_iso = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();

    Some(format!(
        "{}namespace%3A+%22{}%22+AND+label_name%3A+%22{}%22\
         &rangetype=absolute&from={}&to={}",
        config.graylog_base_url,
        url_encode_value(namespace),
        url_encode_value(app_name),
        url_encode_timestamp(&start_iso),
        url_encode_timestamp(&end_iso),
    ))
}

/// Try to parse a datetime string in several formats used across Keep/Prometheus
/// payloads. Returns `None` if no format matches.
fn parse_datetime(s: &str) -> Option<DateTime<Utc>> {
    parse_datetime_raw(s).filter(|dt| dt.year() > 1)
}

/// Format-matching half of [`parse_datetime`], without the zero-time filter.
fn parse_datetime_raw(s: &str) -> Option<DateTime<Utc>> {
    // "2026-05-26 09:06:25.383000"  (space separator, microseconds)
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    // "2026-05-26T09:06:25.265Z"  (ISO 8601 with Z)
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    // "2026-05-26T09:06:25.383000"  (T separator, no timezone)
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    None
}

/// Parse a datetime string and return an ISO 8601 UTC string
/// (`2026-05-26T09:06:25.383Z`). Returns `None` if no format matches.
fn parse_datetime_to_iso(s: &str) -> Option<String> {
    parse_datetime(s).map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// Parse a datetime string and render it in European local time (CET in
/// winter, CEST in summer) as `2026-05-26 11:06:25 CEST`. Returns `None` if no
/// format matches.
fn parse_datetime_to_local(s: &str) -> Option<String> {
    parse_datetime(s).map(|dt| dt.with_timezone(&Berlin).format("%Y-%m-%d %H:%M:%S %Z").to_string())
}

/// Number of whole days elapsed between `s` and now. Returns `None` if `s`
/// doesn't match any known datetime format. Negative results (a start time in
/// the future) are clamped to `0`.
fn days_since(s: &str) -> Option<i64> {
    parse_datetime(s).map(|dt| (Utc::now() - dt).num_days().max(0))
}

/// Percent-encode special characters for use inside a query-string value.
/// Uses `+` for spaces (form-encoding style, matching the Graylog URL format).
fn url_encode_value(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ' ' => "+".to_string(),
            '"' => "%22".to_string(),
            '%' => "%25".to_string(),
            '+' => "%2B".to_string(),
            '&' => "%26".to_string(),
            '=' => "%3D".to_string(),
            '#' => "%23".to_string(),
            _ => c.to_string(),
        })
        .collect()
}

/// Percent-encode `:` in an ISO 8601 timestamp for use as a query-string value.
fn url_encode_timestamp(s: &str) -> String {
    s.replace(':', "%3A")
}

// ---------------------------------------------------------------------------
// Emoji helpers
// ---------------------------------------------------------------------------

pub fn severity_emoji(severity: &str) -> &'static str {
    match severity.to_lowercase().as_str() {
        "critical" => "🔴",
        "warning" => "🟡",
        "info" => "🔵",
        "page" => "🚨",
        _ => "⚪",
    }
}

fn status_emoji(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "firing" => "🔥",
        "resolved" => "✅",
        "acknowledged" => "👀",
        "suppressed" => "🔕",
        _ => "❓",
    }
}

// ---------------------------------------------------------------------------
// HTML stripper
// ---------------------------------------------------------------------------

/// Remove HTML tags from a string, leaving only the inner text.
/// Consecutive whitespace is collapsed to a single space and the result is trimmed.
fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    // Collapse runs of whitespace (including newlines from block elements).
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AlertAnnotations, AlertLabels, AlertSummary, IncidentSummary};

    fn make_config(keep_base_url: &str) -> Config {
        Config {
            port: 8080,
            keep_base_url: keep_base_url.to_string(),
            graylog_base_url: String::new(),
            environment_name: "test".to_string(),
            zulip_email: String::new(),
            zulip_api_key: String::new(),
            zulip_host: String::new(),
            zulip_default_stream: String::new(),
            zulip_namespace_streams: std::collections::HashMap::new(),
            zulip_enabled: false,
            message_ttl_days: 7,
            zulip_request_timeout_secs: 10,
            reminder_default_stream: "Town Square".to_string(),
            reminder_default_topic: "Daily".to_string(),
        }
    }

    fn make_alert(status: &str, severity: &str) -> Alert {
        Alert {
            id: "test-001".into(),
            name: "TestAlert".into(),
            status: status.into(),
            severity: severity.into(),
            started_at: Some("2026-01-01 00:00:00".into()),
            firing_start_time: None,
            last_received: "2026-01-01T01:00:00Z".into(),
            firing_counter: 3,
            fingerprint: "abc123def456".into(),
            assignee: None,
            ends_at: Some("2026-01-01T02:00:00Z".into()),
            generator_url: Some("http://prometheus/graph".into()),
            description: None,
            rca_summary: None,
            correlated_parent_alert: None,
            correlated_parent_fingerprint: None,
            namespace: Some("monitoring".into()),
            labels: AlertLabels {
                pod: Some("my-pod".into()),
                reason: Some("OOMKilled".into()),
                container: None,
                app_name: None,
                instance: None,
                infrastructure: None,
                network: None,
            },
            annotations: AlertAnnotations {
                summary: Some("Pod is out of memory.".into()),
                runbook_url: None,
            },
        }
    }

    #[test]
    fn firing_critical_contains_emoji() {
        let msg = to_markdown(&make_alert("firing", "critical"), &make_config(""));
        assert!(msg.contains("🔴"));
        assert!(msg.contains("🔥"));
    }

    #[test]
    fn resolved_warning_contains_emoji() {
        let msg = to_markdown(&make_alert("resolved", "warning"), &make_config(""));
        assert!(msg.contains("🟡"));
        assert!(msg.contains("✅"));
    }

    #[test]
    fn absent_labels_not_shown() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(!msg.contains("Container"));
        assert!(!msg.contains("Application"));
        assert!(!msg.contains("Instance"));
    }

    #[test]
    fn instance_shown_when_present() {
        let mut alert = make_alert("firing", "warning");
        alert.labels.instance = Some("my-app-0".into());
        let msg = to_markdown(&alert, &make_config(""));
        assert!(msg.contains("- **Instance:** `my-app-0`"));
    }

    #[test]
    fn absent_runbook_not_shown() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(!msg.contains("Runbook"));
    }

    #[test]
    fn prometheus_link_always_present() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(msg.contains("📊"));
        assert!(msg.contains("http://prometheus/graph"));
    }

    #[test]
    fn keep_url_used_when_configured() {
        let msg = to_markdown(
            &make_alert("firing", "warning"),
            &make_config("https://incidents.example.com"),
        );
        // Keep URL appears in the footer, not in the header
        assert!(msg.contains("[Keep]"));
        assert!(msg.contains(
            "https://incidents.example.com/alerts/feed?alertPayloadFingerprint=abc123def456"
        ));
        assert!(!msg.contains("[TestAlert]"));
    }

    #[test]
    fn plain_name_when_no_keep_configured() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        // Name appears as bold text, not a hyperlink
        assert!(msg.contains("**TestAlert**"));
        assert!(!msg.contains("[TestAlert]"));
        assert!(!msg.contains("[Keep]"));
        // Prometheus URL still appears in the footer
        assert!(msg.contains("http://prometheus/graph"));
    }

    #[test]
    fn occurrences_label_used() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(msg.contains("Occurrences"));
        assert!(!msg.contains("Firing count"));
        assert!(msg.contains("3"));
    }

    #[test]
    fn graylog_link_shown_when_configured() {
        let mut alert = make_alert("firing", "warning");
        alert.labels.app_name = Some("my-app".into());
        alert.namespace = Some("monitoring".into());
        let mut config = make_config("");
        config.graylog_base_url = "https://graylog.example.com/search/abc123?q=".to_string();
        let msg = to_markdown(&alert, &config);
        assert!(msg.contains("🔍"));
        assert!(msg.contains("graylog.example.com"));
        assert!(msg.contains("namespace%3A"));
        assert!(msg.contains("my-app"));
    }

    #[test]
    fn graylog_link_hidden_without_base_url() {
        let mut alert = make_alert("firing", "warning");
        alert.labels.app_name = Some("my-app".into());
        let msg = to_markdown(&alert, &make_config(""));
        assert!(!msg.contains("Graylog"));
    }

    #[test]
    fn graylog_link_hidden_without_app_name() {
        let mut config = make_config("");
        config.graylog_base_url = "https://graylog.example.com/search/abc123?q=".to_string();
        // make_alert has app_name = None
        let msg = to_markdown(&make_alert("firing", "warning"), &config);
        assert!(!msg.contains("Graylog"));
    }

    #[test]
    fn rca_summary_shown_when_present() {
        let mut alert = make_alert("firing", "critical");
        alert.rca_summary = Some("Memory leak in the connection pool introduced in v1.4.2.".into());
        let msg = to_markdown(&alert, &make_config(""));
        assert!(msg.contains("**Root cause analysis:**"));
        assert!(msg.contains("Memory leak in the connection pool introduced in v1.4.2."));
    }

    #[test]
    fn rca_summary_hidden_when_absent() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(!msg.contains("Root cause analysis"));
    }

    #[test]
    fn correlated_alert_shown_with_keep_url() {
        let mut alert = make_alert("firing", "critical");
        alert.correlated_parent_alert = Some("ParentAlert".into());
        alert.correlated_parent_fingerprint = Some("deadbeef1234".into());
        let msg = to_markdown(&alert, &make_config("https://incidents.example.com"));
        assert!(msg.contains("**Correlated alerts:**"));
        assert!(msg.contains("[ParentAlert]"));
        assert!(msg.contains("alertPayloadFingerprint=deadbeef1234"));
    }

    #[test]
    fn correlated_alert_hidden_without_keep_url() {
        let mut alert = make_alert("firing", "critical");
        alert.correlated_parent_alert = Some("ParentAlert".into());
        alert.correlated_parent_fingerprint = Some("deadbeef1234".into());
        // No KEEP_BASE_URL configured → bullet must be suppressed entirely
        let msg = to_markdown(&alert, &make_config(""));
        assert!(!msg.contains("Correlated alerts"));
    }

    #[test]
    fn correlated_alert_hidden_when_absent() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config("https://incidents.example.com"));
        assert!(!msg.contains("Correlated alerts"));
    }

    #[test]
    fn zero_ends_at_not_shown() {
        // Go's zero time, sent by Keep/Alertmanager when the alert has not ended.
        let mut alert = make_alert("firing", "warning");
        alert.ends_at = Some("0001-01-01T00:00:00.000Z".into());
        let msg = to_markdown(&alert, &make_config(""));
        assert!(!msg.contains("End time"));
        assert!(msg.contains("Start time"));
    }

    #[test]
    fn times_shown_in_european_summer_time() {
        let mut alert = make_alert("firing", "warning");
        alert.started_at = Some("2026-07-01 10:00:00".into());
        alert.ends_at = Some("2026-07-01T12:30:00Z".into());
        let msg = to_markdown(&alert, &make_config(""));
        assert!(msg.contains("- **Start time:** 2026-07-01 12:00:00 CEST"));
        assert!(msg.contains("- **End time:** 2026-07-01 14:30:00 CEST"));
    }

    #[test]
    fn times_shown_in_european_winter_time() {
        // make_alert: started 2026-01-01 00:00:00 UTC, ends 02:00:00Z
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(msg.contains("- **Start time:** 2026-01-01 01:00:00 CET"));
        assert!(msg.contains("- **End time:** 2026-01-01 03:00:00 CET"));
    }

    #[test]
    fn no_dates_in_output() {
        let msg = to_markdown(&make_alert("firing", "warning"), &make_config(""));
        assert!(!msg.contains("Started"));
        assert!(!msg.contains("Last seen"));
        assert!(!msg.contains("Ends"));
        assert!(!msg.contains("Fingerprint"));
    }

    // ── AlertWithIncident ────────────────────────────────────────────────────

    fn make_alert_with_incident() -> AlertWithIncident {
        AlertWithIncident {
            alert: make_alert("firing", "critical"),
            incident_id: "4ee4a928-7c16-4a18-b2dd-be1e17bb8aa6".into(),
            incident_name: "My first incident".into(),
        }
    }

    #[test]
    fn alert_with_incident_renders_name_and_description() {
        let mut awi = make_alert_with_incident();
        awi.alert.description = Some("Pod is stuck in CrashLoopBackOff.".into());
        let msg = alert_with_incident_to_markdown(&awi, &make_config(""));
        assert_eq!(msg, "🔥 TestAlert: Pod is stuck in CrashLoopBackOff.");
    }

    #[test]
    fn alert_with_incident_renders_name_only_when_no_description() {
        let awi = make_alert_with_incident();
        let msg = alert_with_incident_to_markdown(&awi, &make_config(""));
        assert_eq!(msg, "🔥 TestAlert");
    }

    #[test]
    fn alert_with_incident_appends_keep_link_when_configured() {
        let awi = make_alert_with_incident();
        let msg = alert_with_incident_to_markdown(&awi, &make_config("https://incidents.example.com"));
        assert_eq!(
            msg,
            "🔥 TestAlert [View alert](https://incidents.example.com/alerts/feed?alertPayloadFingerprint=abc123def456)"
        );
    }

    // ── Reminder ─────────────────────────────────────────────────────────────

    /// `start_time` is 66 days before "now" so tests can assert an exact,
    /// stable day count regardless of when they run.
    fn make_reminder() -> Reminder {
        let sixty_six_days_ago = (Utc::now() - chrono::Duration::days(66))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        Reminder {
            alerts: vec![AlertSummary {
                alertname: "KubePodCrashLooping".into(),
                namespace: Some("monitoring".into()),
                application: Some("crash-test-app".into()),
                start_time: sixty_six_days_ago.clone(),
                occurrences: 2,
                fingerprint: "b58e9384887fe382".into(),
            }],
            incidents: vec![IncidentSummary {
                name: "My first incident".into(),
                assignee: Some("developer@hoprnet.org".into()),
                alerts_count: 2,
                incident_id: "4ee4a928-7c16-4a18-b2dd-be1e17bb8aa6".into(),
                start_time: sixty_six_days_ago,
            }],
        }
    }

    #[test]
    fn reminder_header_names_environment() {
        // make_config sets environment_name to "test".
        let msg = reminder_to_markdown(&make_reminder(), &make_config(""));
        assert!(msg.contains("### Open alerts and incidents in test"));
    }

    #[test]
    fn reminder_renders_alert_bullet() {
        let msg = reminder_to_markdown(&make_reminder(), &make_config(""));
        assert!(msg.contains(
            "- 🔥 crash-test-app: KubePodCrashLooping is opened for 66 days and has 2 occurrences."
        ));
    }

    #[test]
    fn reminder_renders_incident_bullet() {
        let msg = reminder_to_markdown(&make_reminder(), &make_config(""));
        assert!(msg.contains(
            "- 🚨 'My first incident' assigned to developer@hoprnet.org is opened for 66 days and has 2 alerts."
        ));
    }

    #[test]
    fn reminder_alert_bullet_omits_namespace() {
        let msg = reminder_to_markdown(&make_reminder(), &make_config(""));
        assert!(!msg.contains("monitoring"));
    }

    #[test]
    fn reminder_days_opened_computed_from_start_time() {
        let mut reminder = make_reminder();
        let ten_days_ago = (Utc::now() - chrono::Duration::days(10))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        reminder.alerts[0].start_time = ten_days_ago;
        let msg = reminder_to_markdown(&reminder, &make_config(""));
        assert!(msg.contains("is opened for 10 days"));
    }

    #[test]
    fn reminder_days_opened_placeholder_when_unparseable() {
        let mut reminder = make_reminder();
        reminder.alerts[0].start_time = "not-a-date".into();
        reminder.incidents[0].start_time = "not-a-date".into();
        let msg = reminder_to_markdown(&reminder, &make_config(""));
        assert!(msg.contains("is opened for — days"));
    }

    #[test]
    fn reminder_empty_has_no_bullets() {
        let reminder = Reminder { alerts: vec![], incidents: vec![] };
        let msg = reminder_to_markdown(&reminder, &make_config(""));
        assert!(!msg.contains("- "));
    }

    #[test]
    fn reminder_uses_keep_urls_when_configured() {
        let msg = reminder_to_markdown(&make_reminder(), &make_config("https://incidents.example.com"));
        assert!(msg.contains(
            "[View alert](https://incidents.example.com/alerts/feed?alertPayloadFingerprint=b58e9384887fe382)"
        ));
        assert!(msg.contains(
            "[View incident](https://incidents.example.com/incidents/4ee4a928-7c16-4a18-b2dd-be1e17bb8aa6/alerts)"
        ));
    }

    #[test]
    fn reminder_omits_links_when_keep_not_configured() {
        let msg = reminder_to_markdown(&make_reminder(), &make_config(""));
        assert!(!msg.contains("[View alert]"));
        assert!(!msg.contains("[View incident]"));
    }
}
