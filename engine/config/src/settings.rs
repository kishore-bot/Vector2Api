//! The sections that the engine reads itself: `[app]`, `[server]`, `[limits]`.

use std::path::PathBuf;
use std::time::Duration;

use v2_core::StartupError;
use v2_schema::{Data, Field, Type, Value};

use crate::file::{Config, SectionType};

type Result<T> = std::result::Result<T, StartupError>;

/// `[app]`
#[derive(Debug, Clone)]
pub struct AppSettings {
    pub name: String,
}

/// `[server]`
#[derive(Debug, Clone)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub workers: u16,
    /// PEM files.
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    /// Also serve HTTP/1.1 and HTTP/2, over TCP on the same port.
    pub http_tcp: bool,
    pub errors: ErrorShape,
    pub event_loop: EventLoop,
    pub log: LogForm,
}

/// How a line of the log is written when the app configures no logging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogForm {
    Text,
    /// One JSON object for each line.
    Json,
}

/// The JSON of an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorShape {
    Vector,
    /// RFC 9457
    Problem,
}

/// What runs the Python handlers. The `VECTOR_LOOP` variable wins over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventLoop {
    /// Our own, part of the engine.
    Vector2loop,
    /// asyncio where uvloop does not run, such as on Windows.
    Uvloop,
    Asyncio,
}

impl EventLoop {
    /// What runs when nobody says it: ours on the systems that it has code for.
    pub const DEFAULT: Self =
        if cfg!(any(target_os = "linux", target_os = "macos", windows)) { Self::Vector2loop } else { Self::Uvloop };

    /// As `vector.toml` and `VECTOR_LOOP` write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vector2loop => "vector2loop",
            Self::Uvloop => "uvloop",
            Self::Asyncio => "asyncio",
        }
    }
}

/// `[limits]`, over what the code of the application says. None means no limit.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitSettings {
    pub max_connections: usize,
    pub tcp_connections: usize,
    pub tcp_connections_per_address: usize,
    pub max_streams_per_connection: u32,
    pub max_inflight: usize,
    pub max_live: usize,
    /// What waits for one client of a session at most, in messages and bytes.
    pub session_send_messages: usize,
    pub session_send_bytes: usize,
    /// Requests that wait for Python.
    pub max_queue: usize,
    /// A request that waited longer than this for Python is not started any more.
    pub max_wait: Duration,
    pub max_memory: Option<u64>,
    /// For every tenant on its own: requests at the same time, requests in a
    /// second, and how many of those may come at once.
    pub tenant_inflight: Option<usize>,
    pub tenant_rate: Option<f64>,
    pub tenant_burst: u32,
    pub max_header_bytes: u64,
    pub max_body_bytes: usize,
    pub handshake_timeout: Duration,
    pub idle_timeout: Duration,
    pub request_deadline: Duration,
    pub write_timeout: Duration,
    pub drain: Duration,
    /// A call that holds up all other requests for longer is reported in the
    /// log. Zero turns this off.
    pub slow_step: Duration,
    /// Runs of work (jobs, events, schedules) at once in one worker. Work never
    /// takes the places of requests.
    pub max_work: usize,
    /// Keys of `@state` at once in one worker, and readers of one key.
    pub max_states: usize,
    pub state_readers: usize,
    /// `@command(once=True)`: how many hours an `Idempotency-Key` is kept, and
    /// the largest answer that is stored for one.
    pub once_hours: u32,
    pub once_answer_bytes: usize,
    /// The longest `Idempotency-Key` that such a route takes, 1 to 255.
    pub once_key: usize,
    /// `rates = "redis"`: all machines count the rates of routes together, on
    /// the server of `[cache]`.
    pub shared_rates: bool,
}

impl Default for LimitSettings {
    fn default() -> Self {
        let seconds = Duration::from_secs;
        Self {
            max_connections: 10_000,
            tcp_connections: 1_024,
            tcp_connections_per_address: 256,
            max_streams_per_connection: 100,
            max_inflight: 1_024,
            max_live: 64,
            session_send_messages: 64,
            session_send_bytes: 1024 * 1024,
            max_queue: 4_096,
            max_wait: seconds(5),
            max_memory: None,
            tenant_inflight: None,
            tenant_rate: None,
            tenant_burst: 20,
            max_header_bytes: 16 * 1024,
            max_body_bytes: 1024 * 1024,
            handshake_timeout: seconds(10),
            idle_timeout: seconds(30),
            request_deadline: seconds(30),
            write_timeout: seconds(10),
            drain: seconds(10),
            slow_step: Duration::from_millis(100),
            max_work: 64,
            max_states: 1_024,
            once_hours: 24,
            once_answer_bytes: 256 * 1024,
            once_key: 255,
            state_readers: 256,
            shared_rates: false,
        }
    }
}

impl Config {
    pub fn app(&mut self) -> Result<AppSettings> {
        let fields = vec![optional("name", TEXT, "\"app\"")];
        let mut values = self.fields("app", "AppSettings", fields)?;
        Ok(AppSettings {
            name: values.text().unwrap_or_else(|| "app".into()),
        })
    }

    pub fn server(&mut self) -> Result<ServerSettings> {
        let fields = vec![
            optional("host", TEXT, "\"127.0.0.1\""),
            optional("port", number(0, 65_535), "8443"),
            optional("workers", number(1, 64), "1"),
            optional("cert", TEXT, "null"),
            optional("key", TEXT, "null"),
            optional("http_tcp", Type::Bool, "false"),
            optional("errors", choice(["vector", "problem"]), "\"vector\""),
            optional("loop", choice(["vector2loop", "uvloop", "asyncio"]), &format!("{:?}", EventLoop::DEFAULT.name())),
            optional("log", choice(["text", "json"]), "\"text\""),
        ];
        let mut values = self.fields("server", "ServerSettings", fields)?;
        Ok(ServerSettings {
            host: values.text().unwrap_or_else(|| "127.0.0.1".into()),
            port: values.number().unwrap_or(8443),
            workers: values.number().unwrap_or(1),
            cert: values.text().map(|path| self.folder.join(path)),
            key: values.text().map(|path| self.folder.join(path)),
            http_tcp: values.flag().unwrap_or(false),
            errors: match values.text().as_deref() {
                Some("problem") => ErrorShape::Problem,
                _ => ErrorShape::Vector,
            },
            event_loop: match values.text().as_deref() {
                Some("vector2loop") => EventLoop::Vector2loop,
                Some("uvloop") => EventLoop::Uvloop,
                Some("asyncio") => EventLoop::Asyncio,
                _ => EventLoop::DEFAULT,
            },
            log: match values.text().as_deref() {
                Some("json") => LogForm::Json,
                _ => LogForm::Text,
            },
        })
    }

    /// `code` with what `[limits]` says instead.
    pub fn limits(&mut self, code: LimitSettings) -> Result<LimitSettings> {
        const COUNT: Type = number(1, i64::MAX);
        const SECONDS: Type = Type::Float {
            min: 0.0,
            max: 31_536_000.0,
        };
        const RATE: Type = Type::Float {
            min: f64::MIN_POSITIVE,
            max: f64::MAX,
        };
        let count = |n: usize| n.to_string();
        let time = |time: Duration| time.as_secs_f64().to_string();
        let or_null = |n: Option<String>| n.unwrap_or_else(|| "null".into());
        let small = number(1, i64::from(u32::MAX));
        let c = &code;
        let fields = vec![
            optional("max_connections", COUNT, &count(c.max_connections)),
            optional("tcp_connections", COUNT, &count(c.tcp_connections)),
            optional(
                "tcp_connections_per_address",
                COUNT,
                &count(c.tcp_connections_per_address),
            ),
            optional(
                "max_streams_per_connection",
                small.clone(),
                &c.max_streams_per_connection.to_string(),
            ),
            optional("max_inflight", COUNT, &count(c.max_inflight)),
            optional("max_live", COUNT, &count(c.max_live)),
            optional("session_send_messages", number(1, 65_536), &count(c.session_send_messages)),
            optional("session_send_bytes", COUNT, &count(c.session_send_bytes)),
            optional("max_queue", COUNT, &count(c.max_queue)),
            optional("max_wait", SECONDS, &time(c.max_wait)),
            optional(
                "max_memory",
                COUNT,
                &or_null(c.max_memory.map(|n| n.to_string())),
            ),
            optional(
                "tenant_inflight",
                COUNT,
                &or_null(c.tenant_inflight.map(count)),
            ),
            optional(
                "tenant_rate",
                RATE,
                &or_null(c.tenant_rate.map(|n| n.to_string())),
            ),
            optional("tenant_burst", small, &c.tenant_burst.to_string()),
            optional("max_header_bytes", COUNT, &c.max_header_bytes.to_string()),
            optional("max_body_bytes", COUNT, &count(c.max_body_bytes)),
            optional("handshake_timeout", SECONDS, &time(c.handshake_timeout)),
            optional("idle_timeout", SECONDS, &time(c.idle_timeout)),
            optional("request_deadline", SECONDS, &time(c.request_deadline)),
            optional("write_timeout", SECONDS, &time(c.write_timeout)),
            optional("drain", SECONDS, &time(c.drain)),
            optional("slow_step", SECONDS, &time(c.slow_step)),
            optional("max_work", COUNT, &count(c.max_work)),
            optional("max_states", number(1, 1_000_000), &count(c.max_states)),
            optional("once_hours", number(1, 8_760), &c.once_hours.to_string()),
            // The column of the table takes 8 MiB.
            optional("once_answer_bytes", number(1, 8 * 1024 * 1024), &count(c.once_answer_bytes)),
            optional("once_key", number(1, 255), &count(c.once_key)),
            optional("state_readers", number(1, 65_536), &count(c.state_readers)),
            optional("rates", choice(["local", "redis"]), if c.shared_rates { "\"redis\"" } else { "\"local\"" }),
        ];
        self.limits_in_code = Some(code.clone());
        let mut v = self.fields("limits", "Limits", fields)?;
        // In the order of the fields above.
        Ok(LimitSettings {
            max_connections: v.number().unwrap_or(code.max_connections),
            tcp_connections: v.number().unwrap_or(code.tcp_connections),
            tcp_connections_per_address: v.number().unwrap_or(code.tcp_connections_per_address),
            max_streams_per_connection: v.number().unwrap_or(code.max_streams_per_connection),
            max_inflight: v.number().unwrap_or(code.max_inflight),
            max_live: v.number().unwrap_or(code.max_live),
            session_send_messages: v.number().unwrap_or(code.session_send_messages),
            session_send_bytes: v.number().unwrap_or(code.session_send_bytes),
            max_queue: v.number().unwrap_or(code.max_queue),
            max_wait: v.seconds().unwrap_or(code.max_wait),
            max_memory: v.number().or(code.max_memory),
            tenant_inflight: v.number().or(code.tenant_inflight),
            tenant_rate: v.float().or(code.tenant_rate),
            tenant_burst: v.number().unwrap_or(code.tenant_burst),
            max_header_bytes: v.number().unwrap_or(code.max_header_bytes),
            max_body_bytes: v.number().unwrap_or(code.max_body_bytes),
            handshake_timeout: v.seconds().unwrap_or(code.handshake_timeout),
            idle_timeout: v.seconds().unwrap_or(code.idle_timeout),
            request_deadline: v.seconds().unwrap_or(code.request_deadline),
            write_timeout: v.seconds().unwrap_or(code.write_timeout),
            drain: v.seconds().unwrap_or(code.drain),
            slow_step: v.seconds().unwrap_or(code.slow_step),
            max_work: v.number().unwrap_or(code.max_work),
            max_states: v.number().unwrap_or(code.max_states),
            once_hours: v.number().unwrap_or(code.once_hours),
            once_answer_bytes: v.number().unwrap_or(code.once_answer_bytes),
            once_key: v.number().unwrap_or(code.once_key),
            state_readers: v.number().unwrap_or(code.state_readers),
            shared_rates: v.text().map_or(code.shared_rates, |kind| kind == "redis"),
        })
    }

    pub(crate) fn fields(
        &mut self,
        section: &str,
        class: &str,
        fields: Vec<Field>,
    ) -> Result<Values> {
        let ty = SectionType {
            class: class.into(),
            ty: Type::Object(fields),
            secrets: Vec::new(),
        };
        Ok(match self.read(section, &ty)? {
            Data::Object(values) => Values(values.into_iter()),
            _ => Values(Vec::new().into_iter()),
        })
    }
}

pub(crate) const TEXT: Type = Type::Text {
    min_len: 1,
    max_len: 4096,
    rule: None,
};

pub(crate) const fn number(min: i64, max: i64) -> Type {
    Type::Int { min, max }
}

pub(crate) fn choice<const N: usize>(names: [&str; N]) -> Type {
    Type::Choice(names.map(|name| Value::Text(name.into())).into())
}

/// A field with a default, written as JSON.
pub(crate) fn optional(name: &str, ty: Type, default: &str) -> Field {
    Field {
        name: name.into(),
        ty,
        required: false,
        default: Some(default.as_bytes().into()),
    }
}

/// The checked values of a section, taken in the order of its fields.
pub(crate) struct Values(std::vec::IntoIter<Option<Data>>);

impl Values {
    fn next(&mut self) -> Option<Value> {
        match self.0.next()?? {
            Data::Value(value) => Some(value),
            _ => None,
        }
    }

    pub(crate) fn text(&mut self) -> Option<String> {
        match self.next()? {
            Value::Text(text) => Some(text.into()),
            _ => None,
        }
    }

    /// A list of texts.
    pub(crate) fn texts(&mut self) -> Option<Vec<String>> {
        let Data::List(items) = self.0.next()?? else {
            return None;
        };
        let text = |item| match item {
            Data::Value(Value::Text(text)) => Some(text.into()),
            _ => None,
        };
        Some(items.into_iter().filter_map(text).collect())
    }

    pub(crate) fn flag(&mut self) -> Option<bool> {
        match self.next()? {
            Value::Bool(flag) => Some(flag),
            _ => None,
        }
    }

    pub(crate) fn number<T: TryFrom<i64>>(&mut self) -> Option<T> {
        match self.next()? {
            Value::Int(number) => T::try_from(number).ok(),
            _ => None,
        }
    }

    pub(crate) fn float(&mut self) -> Option<f64> {
        match self.next()? {
            Value::Float(number) => Some(number),
            _ => None,
        }
    }

    fn seconds(&mut self) -> Option<Duration> {
        self.float().map(Duration::from_secs_f64)
    }
}
