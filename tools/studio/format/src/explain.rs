use serde::{Deserialize, Serialize};

use crate::{Param, Place, Schema};

/// The answer of `vector2 explain --json`: what the app is made of. A thing is
/// named by `id`, `feature.Class` or `feature.Class.method`; lists such as
/// `uses` hold ids.
///
/// ```json
/// {"format": 1, "app": "shop", "shape": "modular",
///  "features": [{"name": "orders"}], "units": [], "contracts": [],
///  "routes": [], "tables": [], "events": [], "functions": []}
/// ```
///
/// When the app does not load: `{"format": 1, "error": "app.py: ..."}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Explain {
    pub format: u32,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub app: String,
    /// `monolith`, `modular` or `services`.
    #[serde(default)]
    pub shape: String,
    #[serde(default)]
    pub features: Vec<Feature>,
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub contracts: Vec<Contract>,
    #[serde(default)]
    pub routes: Vec<Route>,
    #[serde(default)]
    pub tables: Vec<Table>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub functions: Vec<Function>,
    /// Every way into the app, the routes included, with who may enter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<Way>,
    /// Routes and work that see every row of a model that has a rule of `only`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_reads: Vec<OpenRead>,
}

/// ```json
/// {"name": "orders", "needs": ["postgres"]}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Feature {
    pub name: String,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub at: Option<Place>,
}

/// A class with a role.
///
/// ```json
/// {"id": "orders.OrderService", "role": "service", "feature": "orders",
///  "at": {"file": "features/orders/service.py", "line": 6}, "uses": ["payments.Payments"]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub role: Role,
    #[serde(default)]
    pub feature: Option<String>,
    pub at: Place,
    /// Ids of the units and contracts it asks for.
    #[serde(default)]
    pub uses: Vec<String>,
}

/// ```json
/// "repo"
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Unit,
    Service,
    Repo,
    Provider,
    #[serde(other)]
    Unknown,
}

/// ```json
/// {"id": "payments.Payments", "feature": "payments",
///  "at": {"file": "features/payments/api.py", "line": 4},
///  "service": "payments.PaymentService", "used_by": ["orders.OrderService"],
///  "methods": [{"name": "price", "kind": "query",
///    "at": {"file": "features/payments/api.py", "line": 7}}]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contract {
    pub id: String,
    #[serde(default)]
    pub feature: Option<String>,
    pub at: Place,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub used_by: Vec<String>,
    #[serde(default)]
    pub methods: Vec<Method>,
}

/// ```json
/// {"name": "charge", "kind": "command", "at": {"file": "api.py", "line": 9},
///  "input": [{"name": "order", "place": "body", "schema": {"kind": "int"}}],
///  "output": {"kind": "object", "fields": []}}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Method {
    pub name: String,
    pub kind: MethodKind,
    pub at: Place,
    #[serde(default)]
    pub input: Vec<Param>,
    #[serde(default)]
    pub output: Option<Schema>,
}

/// ```json
/// "query"
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodKind {
    Query,
    Command,
    #[serde(other)]
    Unknown,
}

/// One HTTP route. `method` and `path` together name it.
///
/// ```json
/// {"method": "POST", "path": "/orders/{id}/pay", "handler": "orders.Orders.pay",
///  "feature": "orders", "public": false, "permission": "orders:pay",
///  "at": {"file": "features/orders/unit.py", "line": 14},
///  "input": [{"name": "id", "place": "path", "schema": {"kind": "int"}, "required": true}],
///  "tables": ["orders"], "events": ["orders.Paid"], "notes": ["in one transaction"]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Route {
    pub method: String,
    pub path: String,
    pub handler: String,
    #[serde(default)]
    pub feature: Option<String>,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub permission: Option<String>,
    pub at: Place,
    #[serde(default)]
    pub input: Vec<Param>,
    #[serde(default)]
    pub output: Option<Schema>,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
    /// Facts in plain words: guards, limits, cache, transaction.
    #[serde(default)]
    pub notes: Vec<String>,
    /// The status when it works, when `success=` says another than 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The error classes of `errors=`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<Raised>,
}

/// One error that a route says it may raise.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Raised {
    pub name: String,
    pub status: u16,
    pub code: String,
    /// The first line of its docstring.
    #[serde(default)]
    pub text: String,
}

/// ```json
/// {"name": "orders", "feature": "orders", "at": {"file": "models.py", "line": 4},
///  "used_by": ["orders.OrderRepo.recent"]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    #[serde(default)]
    pub feature: Option<String>,
    #[serde(default)]
    pub at: Option<Place>,
    #[serde(default)]
    pub used_by: Vec<String>,
}

/// ```json
/// {"id": "payments.Paid", "durable": true, "at": {"file": "api.py", "line": 12},
///  "sent_by": ["payments.PaymentService"], "received_by": []}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    #[serde(default)]
    pub durable: bool,
    pub at: Place,
    #[serde(default)]
    pub sent_by: Vec<String>,
    #[serde(default)]
    pub received_by: Vec<String>,
}

/// A `@db` function.
///
/// ```json
/// {"id": "orders.OrderRepo.recent", "at": {"file": "repo.py", "line": 8},
///  "tables": ["orders"], "writes": false}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Function {
    pub id: String,
    pub at: Place,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub writes: bool,
}

/// One way into the app. `kind` is `route`, `stream`, `session`, `webhook`,
/// `message` (MQTT), `broker`, `path` (a web path of a module), `remote` (another
/// service of a split app) or the name of the module of another mark.
///
/// ```json
/// {"kind": "webhook", "name": "POST /stripe", "handler": "orders.Orders.paid",
///  "sender": "stripe", "who": "calls signed by stripe"}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Way {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub handler: Option<String>,
    /// Open to everybody, because the app or the module says so.
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub permission: Option<String>,
    /// The class that checks the signature of another system.
    #[serde(default)]
    pub sender: Option<String>,
    /// Who may enter, in plain words.
    #[serde(default)]
    pub who: String,
    #[serde(default)]
    pub at: Option<Place>,
}

/// `entry` reads `model`, which has a rule of `only` for `permissions`, and names
/// none of them in `allow=`: it sees every row of the tenant.
///
/// ```json
/// {"entry": "tasks.Tasks.all", "model": "Task", "table": "tasks",
///  "permissions": ["tasks:mine"], "through": "tasks.TaskRepo.all"}
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenRead {
    pub entry: String,
    pub model: String,
    pub table: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// The `@db` function that reads it.
    #[serde(default)]
    pub through: String,
    #[serde(default)]
    pub at: Option<Place>,
}
