//! OTLP metrics. Disabled (no-op instruments) unless `OTEL_EXPORTER_OTLP_ENDPOINT` is set.
//!
//! Standard `OTEL_*` env vars (endpoint, headers, `OTEL_METRIC_EXPORT_INTERVAL`) are honoured
//! by the OTLP exporter; the service name defaults to `notification-service`.

use std::{sync::OnceLock, time::Duration};

use opentelemetry::{
    global,
    metrics::{Counter, Histogram},
    KeyValue,
};
use opentelemetry_otlp::MetricExporter;
use opentelemetry_sdk::{
    metrics::{PeriodicReader, SdkMeterProvider},
    Resource,
};

use crate::MessageStore;

struct Instruments {
    received: Counter<u64>,
    rejected: Counter<u64>,
    deliveries: Counter<u64>,
    failures: Counter<u64>,
    duration: Histogram<f64>,
}

static INSTRUMENTS: OnceLock<Instruments> = OnceLock::new();

fn instruments() -> &'static Instruments {
    INSTRUMENTS.get_or_init(|| {
        let meter = global::meter("notification-service");
        Instruments {
            received: meter
                .u64_counter("notification_service.payloads.received")
                .with_description("Payloads accepted by the HTTP API")
                .build(),
            rejected: meter
                .u64_counter("notification_service.payloads.rejected")
                .with_description("Payloads rejected for missing required fields")
                .build(),
            deliveries: meter
                .u64_counter("notification_service.deliveries")
                .with_description("Zulip delivery attempts by outcome")
                .build(),
            failures: meter
                .u64_counter("notification_service.delivery.failures")
                .with_description("Failed Zulip deliveries by reason")
                .build(),
            duration: meter
                .f64_histogram("notification_service.zulip.request.duration")
                .with_unit("s")
                .with_description("Zulip API request latency")
                .build(),
        }
    })
}

/// Start the OTLP exporter and register the message-store gauge. Returns the provider to flush on shutdown.
pub fn init(messages: MessageStore) -> Option<SdkMeterProvider> {
    if std::env::var_os("OTEL_EXPORTER_OTLP_ENDPOINT").is_none()
        && std::env::var_os("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT").is_none()
    {
        tracing::info!("OTLP metrics disabled (OTEL_EXPORTER_OTLP_ENDPOINT not set)");
        return None;
    }

    let exporter = match MetricExporter::builder().with_http().build() {
        Ok(e) => e,
        Err(e) => {
            tracing::error!(error = %e, "Failed to build OTLP metric exporter; metrics disabled");
            return None;
        }
    };

    let provider = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(exporter).build())
        .with_resource(
            Resource::builder()
                .with_service_name("notification-service")
                .build(),
        )
        .build();
    global::set_meter_provider(provider.clone());

    global::meter("notification-service")
        .u64_observable_gauge("notification_service.message_store.entries")
        .with_description("Fingerprint to Zulip message ID entries held in memory")
        .with_callback(move |o| {
            let n = messages.lock().map(|s| s.len()).unwrap_or(0);
            o.observe(n as u64, &[]);
        })
        .build();

    tracing::info!("OTLP metrics enabled");
    Some(provider)
}

fn kv(k: &'static str, v: impl Into<String>) -> KeyValue {
    KeyValue::new(k, v.into())
}

/// A payload of `kind` (alert, incident, alert_with_incident, reminder) was accepted.
pub fn payload_received(kind: &'static str, namespace: Option<&str>, status: &str) {
    instruments().received.add(
        1,
        &[
            kv("kind", kind),
            kv("namespace", namespace.unwrap_or("none")),
            kv("status", status),
        ],
    );
}

/// A payload of `kind` was rejected with 422.
pub fn payload_rejected(kind: &'static str) {
    instruments().rejected.add(1, &[kv("kind", kind)]);
}

/// Zulip was enabled but not configured, so the payload was dropped.
pub fn delivery_skipped(kind: &'static str) {
    instruments().deliveries.add(
        1,
        &[
            kv("kind", kind),
            kv("operation", "none"),
            kv("result", "skipped"),
            kv("stream", "none"),
        ],
    );
}

/// Record one Zulip API call. `operation` is `post` or `patch`; `error` is the failure text, if any.
pub fn delivery(
    kind: &'static str,
    operation: &'static str,
    stream: &str,
    elapsed: Duration,
    error: Option<&str>,
) {
    let i = instruments();
    let result = if error.is_some() {
        "failure"
    } else {
        "success"
    };
    i.deliveries.add(
        1,
        &[
            kv("kind", kind),
            kv("operation", operation),
            kv("result", result),
            kv("stream", stream),
        ],
    );
    i.duration.record(
        elapsed.as_secs_f64(),
        &[kv("operation", operation), kv("result", result)],
    );
    if let Some(e) = error {
        i.failures.add(
            1,
            &[
                kv("kind", kind),
                kv("stream", stream),
                kv("reason", failure_reason(e)),
            ],
        );
    }
}

/// Bucket an error string into a low-cardinality reason.
fn failure_reason(error: &str) -> &'static str {
    if error.contains("STREAM_DOES_NOT_EXIST") {
        "stream_not_found"
    } else if error.starts_with("HTTP request failed") {
        "transport"
    } else if error.contains("API error") || error.contains("PATCH error") {
        "api_error"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::failure_reason;

    #[test]
    fn classifies_failures() {
        assert_eq!(
            failure_reason(r#"Zulip API error 400 Bad Request: {"code":"STREAM_DOES_NOT_EXIST"}"#),
            "stream_not_found"
        );
        assert_eq!(
            failure_reason("HTTP request failed: timed out"),
            "transport"
        );
        assert_eq!(
            failure_reason("Zulip API error 500 Internal Server Error: x"),
            "api_error"
        );
        assert_eq!(failure_reason("Zulip PATCH error 404: x"), "api_error");
        assert_eq!(failure_reason("Failed to parse Zulip response"), "other");
    }
}
