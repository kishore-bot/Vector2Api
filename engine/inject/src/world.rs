//! What the graph is told about the application.

use v2_core::StartupError;

/// The number of a type. The bridge gives one type the same number each time.
pub type TypeId = u32;
/// The number of a class, a function or an object that provides something.
pub type SourceId = u32;

#[derive(Debug, Clone)]
pub struct TypeInfo {
    pub name: String,
    /// Where it is defined.
    pub module: String,
    /// It has no classes below it that count: only a provider that says it
    /// gives exactly this type fits.
    pub protocol: bool,
    /// The caller of a request. It comes from the login, never from a provider.
    pub caller: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unit,
    /// A value that exists already.
    Object,
    Class,
    Function,
    /// A section of `vector.toml`, already read.
    Settings,
    Caller,
    /// Every provider of a type.
    List,
    /// What stands for a contract. It is made from the service that gives it.
    Contract,
    /// An object of an installed module. It is made from its entry name alone, so
    /// it asks the graph for nothing.
    Module,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// One value for the whole application.
    App,
    /// A new value for every request.
    Request,
}

/// The part a provider plays in a feature. The order is unit, service, repo:
/// each one asks the ones after it. A unit is told by its `Kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// `@provider`, an object, a setting: everybody may ask for it.
    Plain,
    /// `@service`: the rules of the business.
    Service,
    /// `@repo`: reads and writes data.
    Repo,
}

/// How a provider came into the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The application lists it.
    Listed,
    /// It is marked in a module that the asker can see.
    Automatic,
    /// It stands in for another one, in a test.
    Replaced,
    /// The framework made it.
    Built,
    /// An installed module in use provides it. A provider of the application with
    /// the same type wins over it.
    Module,
}

/// An object that a module in use offers. Nothing is made unless someone asks.
#[derive(Debug, Clone)]
pub struct Offer {
    pub provider: Provider,
    /// It is the only object of its type from the modules, so a want without a
    /// name gets it too, although it has one.
    pub alone: bool,
}

#[derive(Debug, Clone)]
pub struct Provider {
    pub source: SourceId,
    pub name: String,
    pub kind: Kind,
    pub gives: TypeId,
    pub scope: Scope,
    /// Its own name, for when there are several of one type.
    pub label: Option<String>,
    /// The flavors that use it. None: all of them.
    pub flavors: Option<Vec<String>>,
    /// Where it is defined.
    pub module: String,
    /// `module:line`, for messages.
    pub origin: String,
    /// Making it has to be awaited, or it is closed at the end.
    pub waits: bool,
    pub role: Role,
    /// The number of the feature it belongs to, as the bridge counts them.
    pub feature: Option<u32>,
}

/// One thing that a unit, a provider or a handler asks for.
#[derive(Debug, Clone)]
pub struct Want {
    /// The field or parameter.
    pub name: String,
    pub ty: TypeId,
    pub label: Option<String>,
    /// Every provider of the type, in order.
    pub many: bool,
    /// It has a default, so it may get nothing.
    pub optional: bool,
    /// Passed when the value is made. Otherwise it is set as an attribute.
    pub argument: bool,
}

/// The application, as the bridge sees it. Asked only at startup, and only for
/// what is needed: a broken provider that nobody uses stops nothing.
pub trait World {
    fn type_info(&mut self, ty: TypeId) -> TypeInfo;

    /// The type itself and everything it extends, nearest first.
    fn ancestors(&mut self, ty: TypeId) -> Vec<TypeId>;

    /// Whether a value of `provided` can stand for `wanted`. The error says why
    /// the two cannot be compared.
    fn is_a(&mut self, provided: TypeId, wanted: TypeId) -> Result<bool, String>;

    /// The marked providers that a module defines or imports, in order.
    fn marked(&mut self, module: &str) -> Result<Vec<Provider>, StartupError>;

    /// What a provider asks for, in order. Asked once, when it is chosen.
    fn wants(&mut self, provider: &Provider) -> Result<Vec<Want>, StartupError>;

    /// A type that reads a section of `vector.toml`.
    fn settings(&mut self, ty: TypeId) -> Result<Option<Provider>, StartupError>;

    /// `NAME at MODULE:LINE` of a marked provider in any other module. Only for
    /// the message of an error.
    fn unseen(&mut self, ty: TypeId) -> Option<String>;

    /// The provider that stands for a contract. It wants one thing: the service
    /// that gives it. None: the type is no contract.
    fn contract(&mut self, _ty: TypeId) -> Result<Option<Provider>, StartupError> {
        Ok(None)
    }

    /// A circle that stops the start, told before the error, so it can be shown
    /// with its places and ideas.
    fn circle(&mut self, _found: v2_circles::Found) {}

    /// The name of a feature, for messages.
    fn feature_name(&mut self, feature: u32) -> String {
        feature.to_string()
    }

    /// The contracts that the class of a provider gives, for messages.
    fn contracts_of(&mut self, _provider: &Provider) -> Vec<String> {
        Vec::new()
    }

    /// The objects of the modules in use, asked once, before anything is wired.
    fn offered(&mut self) -> Result<Vec<Offer>, StartupError> {
        Ok(Vec::new())
    }

    /// Why a type that a module gives has no provider here, such as a module that
    /// is installed but not in use. It completes "X needs Y, but ...". Only for the
    /// message of an error.
    fn hint(&mut self, _ty: TypeId) -> Option<String> {
        None
    }
}
