# notification-service

A lightweight, high-performance alert notification relay service written in **Rust**. It exposes a REST API that receives alert payloads, enriches them with processing metadata, and dispatches them to a target notification system.

## Architecture

```
                ┌────────────────────────────────────────────────┐
                │              notification-service              │
                │                                                │
Alert sources   │   POST /alerts                                 │
(Keep, etc.) ──►│   ──────────────► Processor ──► Output adapter │──► Zulip
                │                                                │
                └────────────────────────────────────────────────┘
```

## Development

### Rust

```bash
# Set environment variables
cp .env.example .env

# Build and run
just run

# Send a test alert to the running service
just test-alert
```

### Docker

```bash
just docker-build            # Build image tagged :latest
just docker-build 1.2.3      # Build image with a specific tag
just docker-push             # Push to the registry :latest
just docker-push 1.2.3       # Push to the registry
```


### Helm

```bash
# Lint / dry-run (no cluster needed)
just helm-lint
just helm-template

# Install into the default namespace
just helm-install

# Upgrade an existing release
just helm-upgrade

# Uninstall
just helm-uninstall
```

---

## Monitoring (OTLP)

Metrics are pushed over OTLP/HTTP when `OTEL_EXPORTER_OTLP_ENDPOINT` is set (chart: `otel.enabled`, `otel.endpoint`). Without it the instruments are no-ops. `OTEL_METRIC_EXPORT_INTERVAL` sets the export interval.

| Metric (Prometheus name) | Labels | Meaning |
|---|---|---|
| `notification_service_payloads_received_total` | kind, namespace, status | Payloads accepted by the API |
| `notification_service_payloads_rejected_total` | kind | Payloads rejected with 422 |
| `notification_service_deliveries_total` | kind, operation, result, stream | Zulip attempts; `result` is `success`, `failure` or `skipped` |
| `notification_service_delivery_failures_total` | kind, stream, reason | Failed deliveries; `reason` is `stream_not_found`, `transport`, `api_error` or `other` |
| `notification_service_zulip_request_duration_seconds` | operation, result | Zulip API latency histogram |
| `notification_service_message_store_entries` | | Fingerprints tracked in memory (also the liveness signal) |

`kind` is `alert`, `incident`, `alert_with_incident` or `reminder`.

With `prometheusRule.enabled` the chart creates the alerts `NotificationDeliveryFailing`, `NotificationAlertsNotDelivered`, `NotificationPayloadsRejected`, `NotificationZulipSlow` and `NotificationServiceMetricsAbsent`. Runbooks: `operations/runbooks/` in hoprnet/gitops.

## License

GPL-3.0
