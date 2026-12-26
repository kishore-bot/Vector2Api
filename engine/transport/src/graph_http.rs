//! GraphQL plans select existing HTTP operations without creating a second router.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use bytes::{Bytes, BytesMut};
use http::header::CONTENT_TYPE;
use http::{HeaderMap, Method, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::Body;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};

use crate::operation_uri::{OperationUri, TargetError};

const MAX_FIELDS: usize = 1024;
const MAX_CALLS: usize = 32;
const MAX_DOCUMENT: usize = 64 * 1024;
const PLANNER_CONCURRENCY: usize = 4;

/// Operation metadata derived from the app's fixed GraphQL schema.
pub struct GraphqlFieldSpec {
    pub method: String,
    pub path: String,
    pub path_names: Vec<String>,
    pub query_names: Vec<String>,
    pub has_body: bool,
}

/// Pure GraphQL parsing and validation before any operation is admitted.
pub trait GraphqlPlanner: Send + Sync {
    fn prepare(&self, body: Bytes) -> Result<GraphqlPrepared, GraphqlFailure>;
}

/// Calls in GraphQL execution order and a pure response projector.
pub struct GraphqlPrepared {
    pub calls: Vec<GraphqlCall>,
    pub finish: GraphqlFinish,
}

/// Build the GraphQL response from the results in execution order.
pub type GraphqlFinish =
    Box<dyn FnOnce(Vec<GraphqlResult>) -> Result<Bytes, GraphqlFailure> + Send>;

/// One validated call and its decoded HTTP arguments.
pub struct GraphqlCall {
    pub index: usize,
    pub values: HashMap<String, String>,
    pub body: Bytes,
}

/// Private errors are supplied to the projector as code only.
pub struct GraphqlResult {
    pub code: Option<String>,
    pub response: Bytes,
}

/// A failure outside a dispatched application operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphqlFailure {
    Validation,
    TooLarge,
    Overload,
    Deadline,
    Internal,
}

impl GraphqlFailure {
    /// Static error code for the GraphQL error response.
    pub fn code(self) -> &'static str {
        match self {
            Self::Validation => "E_VALIDATION",
            Self::TooLarge => "E_TOO_LARGE",
            Self::Overload => "E_OVERLOAD",
            Self::Deadline => "E_DEADLINE",
            Self::Internal => "E_INTERNAL",
        }
    }

    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::Validation => StatusCode::BAD_REQUEST,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Overload => StatusCode::SERVICE_UNAVAILABLE,
            Self::Deadline => StatusCode::GATEWAY_TIMEOUT,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<TargetError> for GraphqlFailure {
    fn from(error: TargetError) -> Self {
        match error {
            TargetError::Invalid => Self::Validation,
            TargetError::TooLarge => Self::TooLarge,
        }
    }
}

/// Invalid GraphQL operation metadata at app startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphqlConfigError;

impl fmt::Display for GraphqlConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("regenerate the GraphQL operation mapping from the application contracts")
    }
}

impl std::error::Error for GraphqlConfigError {}

/// Compiled GraphQL field targets and one worker's bounded planning pool.
pub struct GraphqlPlan {
    fields: Vec<GraphqlField>,
    planner: Arc<dyn GraphqlPlanner>,
    slots: Arc<Semaphore>,
}

impl GraphqlPlan {
    /// Validate field metadata before accepting requests.
    pub fn new(
        specs: Vec<GraphqlFieldSpec>,
        planner: Arc<dyn GraphqlPlanner>,
    ) -> Result<Self, GraphqlConfigError> {
        if specs.len() > MAX_FIELDS {
            return Err(GraphqlConfigError);
        }
        let fields = specs
            .into_iter()
            .map(GraphqlField::new)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            fields,
            planner,
            slots: Arc::new(Semaphore::new(PLANNER_CONCURRENCY)),
        })
    }

    pub(crate) async fn prepare(
        &self,
        body: Bytes,
        deadline: Instant,
        limit: usize,
    ) -> Result<GraphqlPrepared, GraphqlFailure> {
        if body.len() > limit.min(MAX_DOCUMENT) {
            return Err(GraphqlFailure::TooLarge);
        }
        let planner = self.planner.clone();
        let prepared = self
            .blocking(deadline, move || planner.prepare(body))
            .await?;
        if prepared.calls.len() > MAX_CALLS {
            return Err(GraphqlFailure::TooLarge);
        }
        let mut loaded = 0usize;
        for call in &prepared.calls {
            let field = self
                .fields
                .get(call.index)
                .ok_or(GraphqlFailure::Validation)?;
            if call.body.is_empty() == field.has_body {
                return Err(GraphqlFailure::Validation);
            }
            field.validate_values(&call.values)?;
            loaded = loaded.saturating_add(call.body.len());
            for (key, value) in &call.values {
                loaded = loaded.saturating_add(key.len()).saturating_add(value.len());
            }
            if loaded > limit {
                return Err(GraphqlFailure::TooLarge);
            }
        }
        Ok(prepared)
    }

    pub(crate) fn target(
        &self,
        index: usize,
        values: &HashMap<String, String>,
        max_head: usize,
    ) -> Result<(Method, Uri), GraphqlFailure> {
        self.fields
            .get(index)
            .ok_or(GraphqlFailure::Validation)?
            .target(values, max_head)
    }

    pub(crate) async fn finish(
        &self,
        project: GraphqlFinish,
        mut results: Vec<GraphqlResult>,
        deadline: Instant,
        limit: usize,
    ) -> Result<Bytes, GraphqlFailure> {
        if results.len() > MAX_CALLS {
            return Err(GraphqlFailure::TooLarge);
        }
        let mut loaded = 0usize;
        for result in &mut results {
            if result.code.is_some() {
                result.response = Bytes::new();
            }
            loaded = loaded.saturating_add(result.response.len());
            if loaded > limit {
                return Err(GraphqlFailure::TooLarge);
            }
        }
        self.blocking(deadline, move || {
            let body = project(results)?;
            if body.len() > limit {
                return Err(GraphqlFailure::TooLarge);
            }
            Ok(body)
        })
        .await
    }

    async fn blocking<T: Send + 'static>(
        &self,
        deadline: Instant,
        operation: impl FnOnce() -> Result<T, GraphqlFailure> + Send + 'static,
    ) -> Result<T, GraphqlFailure> {
        if Instant::now() >= deadline {
            return Err(GraphqlFailure::Deadline);
        }
        // No queue of callers waiting for a planning slot. A dropped or
        // timed-out request cannot release a slot while Python is still running.
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| GraphqlFailure::Overload)?;
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if Instant::now() >= deadline {
                return Err(GraphqlFailure::Deadline);
            }
            operation()
        });
        let result = timeout_at(deadline, task)
            .await
            .map_err(|_| GraphqlFailure::Deadline)?
            .map_err(|_| GraphqlFailure::Internal)??;
        if Instant::now() >= deadline {
            return Err(GraphqlFailure::Deadline);
        }
        Ok(result)
    }
}

pub(crate) struct GraphqlField {
    method: Method,
    path: Vec<Segment>,
    query: Vec<String>,
    names: HashSet<String>,
    has_body: bool,
}

enum Segment {
    Literal(String),
    Parameter(String),
}

impl GraphqlField {
    fn new(spec: GraphqlFieldSpec) -> Result<Self, GraphqlConfigError> {
        let method = Method::from_bytes(spec.method.as_bytes()).map_err(|_| GraphqlConfigError)?;
        // GET has no body. QUERY always has one (RFC 10008).
        if !matches!(
            method,
            Method::GET
                | Method::QUERY
                | Method::POST
                | Method::PUT
                | Method::PATCH
                | Method::DELETE
        ) || (method == Method::GET && spec.has_body)
            || (method == Method::QUERY && !spec.has_body)
        {
            return Err(GraphqlConfigError);
        }
        let mut declared = spec.path_names.iter();
        let path = spec
            .path
            .strip_prefix('/')
            .ok_or(GraphqlConfigError)?
            .split('/')
            .map(|part| {
                if let Some(name) = part
                    .strip_prefix('{')
                    .and_then(|part| part.strip_suffix('}'))
                {
                    let name = declared
                        .next()
                        .filter(|declared| declared.as_str() == name)
                        .ok_or(GraphqlConfigError)?;
                    Ok(Segment::Parameter(name.clone()))
                } else if part.contains(['{', '}', '?', '#', '%']) {
                    Err(GraphqlConfigError)
                } else {
                    Ok(Segment::Literal(part.to_owned()))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if declared.next().is_some() {
            return Err(GraphqlConfigError);
        }
        let mut names = HashSet::with_capacity(spec.path_names.len() + spec.query_names.len());
        for name in spec
            .path_names
            .into_iter()
            .chain(spec.query_names.iter().cloned())
        {
            if name.is_empty() || !names.insert(name) {
                return Err(GraphqlConfigError);
            }
        }
        Ok(Self {
            method,
            path,
            query: spec.query_names,
            names,
            has_body: spec.has_body,
        })
    }

    fn validate_values(&self, values: &HashMap<String, String>) -> Result<(), GraphqlFailure> {
        if values.len() > self.names.len() || !values.keys().all(|name| self.names.contains(name)) {
            return Err(GraphqlFailure::Validation);
        }
        if self.path.iter().any(|part| match part {
            Segment::Parameter(name) => values.get(name).is_none_or(String::is_empty),
            Segment::Literal(_) => false,
        }) {
            return Err(GraphqlFailure::Validation);
        }
        Ok(())
    }

    fn target(
        &self,
        values: &HashMap<String, String>,
        max_head: usize,
    ) -> Result<(Method, Uri), GraphqlFailure> {
        self.validate_values(values)?;
        let mut uri = OperationUri::new(max_head);
        for part in &self.path {
            match part {
                Segment::Literal(part) => uri.literal(part)?,
                Segment::Parameter(name) => {
                    uri.path_value(values.get(name).ok_or(GraphqlFailure::Validation)?)?
                }
            }
        }
        for name in &self.query {
            if let Some(value) = values.get(name) {
                uri.query_value(name, value)?;
            }
        }
        Ok((self.method.clone(), uri.finish()?))
    }
}

pub(crate) fn is_json(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let Some(value) = values.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    values.next().is_none()
        && value
            .split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

/// Read a JSON document while rejecting oversized data and request trailers.
pub(crate) async fn read_document(
    body: &mut (impl Body<Data = Bytes> + Unpin),
    limit: usize,
) -> Result<Bytes, GraphqlFailure> {
    let capacity = limit.min(MAX_DOCUMENT);
    let mut bytes = BytesMut::new();
    while let Some(frame) = body.frame().await {
        let data = frame
            .map_err(|_| GraphqlFailure::Validation)?
            .into_data()
            .map_err(|_| GraphqlFailure::Validation)?;
        if data.len() > capacity.saturating_sub(bytes.len()) {
            return Err(GraphqlFailure::TooLarge);
        }
        bytes.extend_from_slice(&data);
    }
    Ok(bytes.freeze())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::HeaderValue;
    use http_body_util::Full;

    use super::*;

    struct Planner;

    impl GraphqlPlanner for Planner {
        fn prepare(&self, body: Bytes) -> Result<GraphqlPrepared, GraphqlFailure> {
            Ok(GraphqlPrepared {
                calls: vec![GraphqlCall {
                    index: 0,
                    values: HashMap::from([
                        ("id".into(), "a/b".into()),
                        ("filter".into(), "k=x&n=y".into()),
                    ]),
                    body,
                }],
                finish: Box::new(|results| {
                    let [result] = results.as_slice() else {
                        return Err(GraphqlFailure::Internal);
                    };
                    assert_eq!(result.code.as_deref(), Some("E_FORBIDDEN"));
                    assert!(result.response.is_empty());
                    Ok(Bytes::from_static(b"{}"))
                }),
            })
        }
    }

    fn field() -> GraphqlFieldSpec {
        GraphqlFieldSpec {
            method: "POST".into(),
            path: "/items/{id}".into(),
            path_names: vec!["id".into()],
            query_names: vec!["filter".into()],
            has_body: true,
        }
    }

    fn plan() -> GraphqlPlan {
        GraphqlPlan::new(vec![field()], Arc::new(Planner)).unwrap()
    }

    #[test]
    fn preserves_the_fixed_route_and_refuses_unknown_arguments() {
        let plan = plan();
        let mut values = HashMap::from([
            ("id".into(), "../elsewhere?injected=yes".into()),
            ("filter".into(), "a+b&extra".into()),
        ]);
        let (method, path) = plan.target(0, &values, 128).unwrap();
        assert_eq!(method, Method::POST);
        assert_eq!(
            path,
            "/items/..%2Felsewhere%3Finjected%3Dyes?filter=a%2Bb%26extra"
        );
        assert_eq!(plan.target(0, &values, 24), Err(GraphqlFailure::TooLarge));
        values.insert("unlisted".into(), "anything".into());
        assert_eq!(
            plan.target(0, &values, 128),
            Err(GraphqlFailure::Validation)
        );
        values.clear();
        assert_eq!(
            plan.target(0, &values, 128),
            Err(GraphqlFailure::Validation)
        );
        assert_eq!(
            plan.target(1, &values, 128),
            Err(GraphqlFailure::Validation)
        );
    }

    #[test]
    fn a_query_field_has_a_body_and_a_get_field_has_none() {
        let spec = |method: &str, has_body| GraphqlFieldSpec {
            method: method.into(),
            has_body,
            ..field()
        };
        let build = |spec| GraphqlPlan::new(vec![spec], Arc::new(Planner)).is_ok();
        assert!(build(spec("QUERY", true)));
        assert!(!build(spec("QUERY", false)));
        assert!(build(spec("GET", false)));
        assert!(!build(spec("GET", true)));
    }

    #[tokio::test]
    async fn validates_call_body_and_drops_error_payload_before_projection() {
        let plan = plan();
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            plan.prepare(Bytes::new(), deadline, 1024).await,
            Err(GraphqlFailure::Validation)
        ));
        let GraphqlPrepared { mut calls, finish } = plan
            .prepare(Bytes::from_static(b"{\"count\":1}"), deadline, 1024)
            .await
            .unwrap();
        let call = calls.pop().unwrap();
        assert_eq!(call.index, 0);
        assert_eq!(call.body, b"{\"count\":1}"[..]);
        let result = GraphqlResult {
            code: Some("E_FORBIDDEN".into()),
            response: Bytes::from_static(b"fixture-private-details"),
        };
        assert_eq!(
            plan.finish(finish, vec![result], deadline, 1024)
                .await
                .unwrap(),
            "{}"
        );
    }

    #[tokio::test]
    async fn bounds_body_and_media_type_before_preflight() {
        let mut headers = HeaderMap::new();
        headers.append(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        assert!(is_json(&headers));
        headers.append(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        assert!(!is_json(&headers));
        let mut body = Full::new(Bytes::from_static(b"12345"));
        assert_eq!(
            read_document(&mut body, 4).await,
            Err(GraphqlFailure::TooLarge)
        );
        let mut body = Full::new(Bytes::from_static(b"{}"));
        assert_eq!(read_document(&mut body, 64).await.unwrap(), "{}");
    }

    #[tokio::test]
    async fn a_timed_out_worker_keeps_its_planner_slot_until_it_returns() {
        let plan = Arc::new(plan());
        let worker = plan.clone();
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let work = tokio::spawn(async move {
            worker
                .blocking(Instant::now() + Duration::from_millis(100), move || {
                    ready.send(()).unwrap();
                    blocked.recv().unwrap();
                    Ok(())
                })
                .await
        });
        started.await.unwrap();
        assert_eq!(work.await.unwrap(), Err(GraphqlFailure::Deadline));
        assert_eq!(plan.slots.available_permits(), PLANNER_CONCURRENCY - 1);
        let slots = plan
            .slots
            .clone()
            .try_acquire_many_owned((PLANNER_CONCURRENCY - 1) as u32)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        assert!(matches!(
            plan.prepare(Bytes::from_static(b"{}"), deadline, 1024)
                .await,
            Err(GraphqlFailure::Overload)
        ));
        release.send(()).unwrap();
        drop(slots);
        let _remaining = timeout_at(
            deadline,
            plan.slots.acquire_many(PLANNER_CONCURRENCY as u32),
        )
        .await
        .unwrap()
        .unwrap();
    }
}
