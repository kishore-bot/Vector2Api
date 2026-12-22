# 07 Transport

HTTP/3 over QUIC first. Legacy protocols later (P41). Interface and threads: [05-engine.md](05-engine.md).

## Why QUIC first

The owner's direction: use the latest and fastest protocol, add legacy later. TCP and UDP stacks changed a lot by 2026. Kernel QUIC is queued for Linux 7.5 (not available on the WSL 6.18 kernel). So QUIC runs in Rust now.

## Library choice

| Candidate | Version checked in planning | Notes |
| --- | --- | --- |
| `tokio-quiche` (Cloudflare) | 0.23.0 | Production use at Cloudflare |
| `quinn` + `h3` | 0.11.12 + 0.0.9 | `h3` is young |

**Chosen in P02: `quinn` + `h3`.** It beat `tokio-quiche` in all five rounds ([record](records/P02.md)). It stays behind the `Transport` trait ([02](02-architecture.md)), so it can be swapped.

## Features and settings

| Item | Plan |
| --- | --- |
| TLS | 1.3 only. Test certificate in P03. `vector dev` makes a local certificate (P14) |
| UDP | Batch send with GSO, batch receive with GRO, `recvmmsg` where it helps |
| Congestion control | Provider default, tested later |
| 0-RTT | Only for `query`. Never `command` (replay risk) |
| Connection migration | Works, also with several processes ([05 section 11](05-engine.md)) |
| Streams | Bounded per connection ([05 section 6](05-engine.md)) |
| Blocked UDP | Fail with a clear message. Never fall back silently |
| Discovery | Browsers learn HTTP/3 from `Alt-Svc` or DNS. Until P41, use `curl --http3-only` or `vector call` |

## Test relay (P03)

A small UDP relay between client and server can drop, reorder, delay and block packets. Tests: loss 5%, reorder, full block (expect a clear error), connection reset.

## Vector Wire (P12)

A compact binary protocol over QUIC for service to service calls. It skips HTTP headers and reuses compiled schemas. It never replaces QUIC's encryption or congestion control. The trial used 31% less server CPU than HTTP/3 with 64 clients and 22% less with one, on the same work ([record](records/P12.md)). It is kept as a design. It gets built with the microservice mode after Linux, because nothing calls between services before that.

## Later protocols

| Protocol | Phase | Notes |
| --- | --- | --- |
| WebTransport | P38 | Over HTTP/3, streams and datagrams |
| WebSocket | P38 | For clients without WebTransport. RFC 6455 |
| HTTP/2 and HTTP/1.1 | P41 | TCP and TLS. Same router, same checks |
| gRPC | P40 | Over HTTP/2 first |
| GraphQL | P42 | One operation, many transports |
| SSE | P38 | Server push for streams |

## Linux protocol and integration deliverables

Postman and Bruno are export targets. The HTTP versions, SSE and
WebTransport in the table above remain part of the transport plan.

| Deliverable | Phase | Scope |
| --- | --- | --- |
| gRPC | P40 | Typed RPC and streaming from app contracts over HTTP/2 |
| GraphQL | P42 | Schema and operations using the existing app contracts |
| WebSocket | P38 | Bidirectional messages, streaming and bounded channels |
| Postman | P39 | Offline collection export from the HTTP API |
| Bruno | P39 | Offline collection export from the HTTP API |

## File and mail integrations after Linux

These phases follow the Linux completion gate (P48).

| Deliverable | Phase | Scope |
| --- | --- | --- |
| File sharing | P51 | HTTPS uploads and downloads, WebDAV collections, and SFTP and SMB interoperability |
| SMTP | P52 | Authenticated mail submission, outbound relays and inbound mail through a configured gateway |
| FTP and FTPS | P53 | Legacy FTP workflows and FTP protected with TLS |

File sharing uses a configured storage root with explicit tenant and
operation permissions. Cover streaming uploads and downloads, listings,
resumable transfers, quotas and checksum verification. Use established
SFTP and SMB implementations for interoperability. Each connected share
must have a defined identity and tenant boundary. Test that connections
through the gateways enforce the same file access policy. [WebDAV specification](https://datatracker.ietf.org/doc/html/rfc4918) · [Samba client](https://www.samba.org/samba/docs/current/man-html/smbclient.1.html)

SMTP uses a configured relay for outgoing mail and a configured gateway for
incoming mail. Use authenticated submission with verified TLS, bounded
messages and attachments, and the job runner for delivery retries. The
gateway must prevent unauthenticated relaying. Validate against a local
mail sink before enabling delivery in a real environment. [Message submission](https://datatracker.ietf.org/doc/html/rfc6409) · [TLS for email submission](https://datatracker.ietf.org/doc/html/rfc8314)

FTP support targets compatibility with existing transfer systems. Use
FTPS by default, with verified TLS on control and data connections.
Allow cleartext FTP only by explicit opt-in in an isolated development
environment. Restrict credentials, permitted destinations and paths,
and test transfers against established servers and clients.
[FTP over TLS specification](https://www.rfc-editor.org/info/rfc4217/)

## One operation, many transports

The notes ask that one operation be reachable over HTTP, gRPC and WebSocket with the same auth, validation, limits, timeouts, error mapping and tracing. Rule: protocols are not the architecture. Handlers never hold business logic for a transport. See [04](04-developer-api.md).

## Standards to reuse (from the notes)

OpenAPI for HTTP, AsyncAPI and CloudEvents for events, Protocol Buffers for RPC, OpenTelemetry for telemetry. Do not force all protocols into one made-up schema.

## After Linux

Kernel QUIC provider (Linux 7.5 or later), a custom transport if measurements demand it.
