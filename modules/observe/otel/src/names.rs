//! Names of the OpenTelemetry semantic conventions that the export uses, read on
//! opentelemetry.io in December 2026. The numbers of the protobuf fields are those
//! of the files in open-telemetry/opentelemetry-proto.

pub(crate) const METHOD: &str = "http.request.method";
pub(crate) const ROUTE: &str = "http.route";
pub(crate) const STATUS: &str = "http.response.status_code";
pub(crate) const SCHEME: &str = "url.scheme";
pub(crate) const ERROR_TYPE: &str = "error.type";
pub(crate) const DURATION: &str = "http.server.request.duration";
pub(crate) const SERVICE: &str = "service.name";
pub(crate) const INSTANCE: &str = "service.instance.id";
pub(crate) const ENVIRONMENT: &str = "deployment.environment.name";
/// The bucket limits the conventions recommend, in nanoseconds.
pub(crate) const BOUNDS_NS: [u64; 14] = [
    5_000_000, 10_000_000, 25_000_000, 50_000_000, 75_000_000, 100_000_000, 250_000_000, 500_000_000,
    750_000_000, 1_000_000_000, 2_500_000_000, 5_000_000_000, 7_500_000_000, 10_000_000_000,
];
