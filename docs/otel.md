# Traces and metrics to OpenTelemetry

The module `otel` sends what the engine measures to a collector, as OTLP over HTTP. So
Grafana, Jaeger, Honeycomb, Datadog and others can show it.

```bash
vector2 install otel
```

```toml
[modules]
use = ["pulse", "otel"]

[pulse]
enabled = true

[otel]
endpoint = "https://collector.example:4318"
```

A token of the collector is a secret, not a line in the file:

```bash
vector2 secrets set otel.headers --flavor release
# asks for the value, such as: authorization=Bearer abc,x-team=shop
```

| Key | Default | Meaning |
| --- | --- | --- |
| `endpoint` | needed | `https`, or `http` to this computer only |
| `traces`, `metrics` | `true` | send them or not |
| `every_s` | `5` | seconds between two sendings |
| `queue` | `4096` | spans that wait |
| `batch` | `512` | spans in one request |
| `timeout_s` | `10` | the longest time for one request |
| `ca_file` | none | a certificate of your own authority |

- Each request is a span with its route, status and time. The id of the trace comes
  from the header `traceparent` when the caller's address is in `[pulse] trust`
  ([logs](logs.md)), else it is a new one. It goes on to the
  services that you call with [http](http.md).
- A collector that is away never holds up a request. What does not fit in the
  queue is dropped.
- For Prometheus no collector is needed: [`/metrics`](dashboard.md#the-numbers-for-prometheus-metrics).
