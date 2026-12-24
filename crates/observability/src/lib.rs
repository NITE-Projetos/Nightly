use std::sync::OnceLock;

use metrics_exporter_prometheus::PrometheusBuilder;
pub use metrics_exporter_prometheus::PrometheusHandle;
use regex::Regex;
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

static PROMETHEUS_HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

pub fn init_tracing(service_name: &str, json_logs: bool) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("info,{service_name}=debug")));

    let registry = tracing_subscriber::registry().with(filter);
    if json_logs {
        let _ = registry.with(fmt::layer().json()).try_init();
    } else {
        let _ = registry.with(fmt::layer()).try_init();
    }
}

pub fn init_metrics() -> Option<PrometheusHandle> {
    if let Some(handle) = PROMETHEUS_HANDLE.get() {
        return Some(handle.clone());
    }
    match PrometheusBuilder::new().install_recorder() {
        Ok(handle) => {
            let _ = PROMETHEUS_HANDLE.set(handle.clone());
            Some(handle)
        }
        Err(_) => PROMETHEUS_HANDLE.get().cloned(),
    }
}

pub fn redact_secrets(input: &str) -> String {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)PVEAPIToken=[^\s,;]+").expect("valid regex"),
                "PVEAPIToken=[REDACTED]",
            ),
            (
                Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._\-]+").expect("valid regex"),
                "Bearer [REDACTED]",
            ),
            (
                Regex::new(r"\bsk-[A-Za-z0-9_\-]{12,}").expect("valid regex"),
                "[REDACTED_KEY]",
            ),
            (
                Regex::new(r"\bAIza[0-9A-Za-z\-_]{16,}").expect("valid regex"),
                "[REDACTED_KEY]",
            ),
            (
                Regex::new(r"(?i)(postgres(?:ql)?://[^:/\s]+:)[^@\s]+@").expect("valid regex"),
                "${1}[REDACTED]@",
            ),
            (
                Regex::new(
                    r#"(?i)("?(?:api_?key|secret|password|token|client_secret)"?\s*[:=]\s*"?)[^\s",;}{]+"#
                )
                .expect("valid regex"),
                "${1}[REDACTED]",
            ),
        ]
    });

    let mut out = input.to_string();
    for (regex, replacement) in patterns {
        out = regex.replace_all(&out, *replacement).into_owned();
    }
    out
}

pub fn redact_json_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => serde_json::Value::String(redact_secrets(s)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(redact_json_value).collect())
        }
        serde_json::Value::Object(map) => {
            let mut sanitized = serde_json::Map::new();
            for (key, val) in map {
                let lower = key.to_ascii_lowercase();
                if lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("api_key")
                    || lower == "token"
                    || lower.ends_with("_token")
                {
                    sanitized.insert(key.clone(), serde_json::json!("[REDACTED]"));
                } else {
                    sanitized.insert(key.clone(), redact_json_value(val));
                }
            }
            serde_json::Value::Object(sanitized)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_proxmox_bearer_and_api_keys() {
        let raw = "auth=PVEAPIToken=nightly-ro@pve!inv=12345678-aaaa-bbbb Bearer eyJhbGciOiJIUzI1NiJ9.abc sk-proj-1234567890abcdef AIzaSyDUMMYKEY12345678901234 postgres://user:supersecret@127.0.0.1:5432/nightly";
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("12345678-aaaa-bbbb"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!redacted.contains("sk-proj-1234567890abcdef"));
        assert!(!redacted.contains("AIzaSyDUMMYKEY"));
        assert!(!redacted.contains("supersecret"));
        assert!(redacted.contains("PVEAPIToken=[REDACTED]"));
        assert!(redacted.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn redacts_sensitive_json_keys() {
        let val = serde_json::json!({
            "project": "demo",
            "api_token_secret": "should-never-appear",
            "nested": {
                "password": "hidden",
                "note": "ok"
            }
        });
        let redacted = redact_json_value(&val);
        assert_eq!(redacted["api_token_secret"], "[REDACTED]");
        assert_eq!(redacted["nested"]["password"], "[REDACTED]");
        assert_eq!(redacted["nested"]["note"], "ok");
    }
}
