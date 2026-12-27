//! What the app says about roles and rules (the module `roles`): one `Access`
//! object in `provide`. It is read and checked once, when the app is made, and
//! every mistake stops the app.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};
use v2_security::{AccessTable, Roles, valid_permission};

use super::access_stored::{self, StoredCode};
use super::tools::{Tools, module_of, type_name};
use crate::errors::stop;

/// The most permissions that an app has.
const MOST_PERMISSIONS: usize = 1024;

/// A rule class of `Access(rules=[...])`.
pub(crate) struct RuleClass<'py> {
    pub class: Bound<'py, PyAny>,
    permissions: Vec<String>,
}

/// What `allow=` of one route says.
#[derive(Default)]
pub(crate) struct Said {
    pub permission: Option<String>,
    signed_in: bool,
    /// The object of a `Can` class.
    can: bool,
}

/// The `Access` of the app, or nothing.
#[derive(Default)]
pub(crate) struct Access<'py> {
    given: bool,
    /// `refresh` of `stored=StoredRoles()`, in milliseconds.
    stored: Option<u32>,
    roles: Vec<(String, Vec<String>)>,
    rules: Vec<RuleClass<'py>>,
    /// The object itself: its rules with `only` are loaded at every start.
    object: Option<Bound<'py, PyAny>>,
    /// Permissions that work asks for (`allow=` of a `@job`).
    worked: RefCell<HashSet<String>>,
    /// Every permission that the code knows, with its `Can` objects: two classes
    /// may name one permission, and each has its own rules.
    known: RefCell<BTreeMap<String, Vec<Bound<'py, PyAny>>>>,
    /// Permissions that a route asks for.
    used: RefCell<HashSet<String>>,
    /// Permissions of routes that were planned without the database check.
    planned_open: RefCell<HashSet<String>>,
}

fn is_access(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    // The class, not the object: no property of a foreign object runs.
    value.get_type().hasattr("__vector_access__")
}

/// Whether a provider function says that it returns an `Access`.
fn returns_access(tools: &Tools<'_>, value: &Bound<'_, PyAny>) -> PyResult<bool> {
    if !tools.is_function(value)? {
        return Ok(false);
    }
    // A hint that cannot be read is reported by the graph, for a provider that is asked.
    let Ok(hints) = tools.hints(value, "a provider") else {
        return Ok(false);
    };
    let Some(result) = hints.get_item("return")? else {
        return Ok(false);
    };
    match result.cast::<PyType>() {
        Ok(class) => class.hasattr("__vector_access__"),
        Err(_) => Ok(false),
    }
}

const HOW: &str = "Give one Access object to the app: App(..., provide=[Access(roles=[...])])";

impl<'py> Access<'py> {
    /// Finds the `Access` in `provide`, and refuses one that the app would not see.
    pub fn read(
        tools: &Tools<'py>,
        provide: &[Bound<'py, PyAny>],
        replace: &[Bound<'py, PyAny>],
        units: &[Bound<'py, PyAny>],
        // Whether the module `roles` is in `[modules] use`.
        installed: bool,
    ) -> PyResult<Self> {
        let mut found: Option<&Bound<'py, PyAny>> = None;
        for value in provide {
            if value.is_instance_of::<PyType>() && value.hasattr("__vector_access__")?
                || returns_access(tools, value)?
            {
                stop!("the app cannot read Access from a class or a function. {HOW}");
            }
            if is_access(value)? {
                if found.is_some() {
                    stop!("there is more than one Access. An app has one. {HOW}");
                }
                found = Some(value);
            }
        }
        for value in replace {
            if is_access(value)? || returns_access(tools, value)? {
                stop!("replace= cannot take an Access. Give the other one in provide=[...] instead.");
            }
        }
        let mut access = Self::default();
        if let Some(object) = found {
            if !installed {
                stop!("Access needs the module roles. Add \"roles\" to [modules] use.");
            }
            access.given = true;
            access.read_object(object)?;
            access.object = Some(object.clone());
        }
        check_modules(tools, units, found, &access.rules)?;
        Ok(access)
    }

    fn read_object(&mut self, object: &Bound<'py, PyAny>) -> PyResult<()> {
        self.stored = access_stored::refresh(&object.getattr("stored")?)?;
        if self.stored.is_some() {
            self.known.borrow_mut().entry(access_stored::MANAGE.into()).or_default();
        }
        let mut names = HashSet::new();
        for role in object.getattr("roles")?.try_iter()? {
            let role = role?;
            let name: String = role.getattr("name")?.extract()?;
            let mut permissions = Vec::new();
            for permission in role.getattr("permissions")?.try_iter()? {
                let permission = permission?;
                permissions.push(self.learn(&permission)?);
            }
            if !names.insert(name.clone()) {
                stop!("Access(roles=...) has the role {name} twice. Keep one.");
            }
            self.roles.push((name, permissions));
        }
        for class in object.getattr("rules")?.try_iter()? {
            let class = class?;
            let permissions: Vec<String> = class.getattr("__vector_rule__")?.extract()?;
            if permissions.is_empty() || !permissions.iter().all(|name| valid_permission(name)) {
                stop!("{}: @rule needs permission names of a Can class.", type_name(&class));
            }
            if self.rules.iter().any(|one| one.class.is(&class)) {
                stop!("Access(rules=...) has {} twice. Keep one.", type_name(&class));
            }
            for name in &permissions {
                self.known.borrow_mut().entry(name.clone()).or_default();
            }
            self.rules.push(RuleClass { class, permissions });
        }
        if let Some((name, _)) = self.roles.iter().find(|(name, _)| self.known.borrow().contains_key(name)) {
            stop!("{name:?} is the name of a role and of a permission. Rename one.");
        }
        Ok(())
    }

    /// Takes in one permission. A permission of a `Can` class brings the others of
    /// its class, so their rules are checked too.
    fn learn(&self, permission: &Bound<'py, PyAny>) -> PyResult<String> {
        let name: String = permission.extract()?;
        if !valid_permission(&name) {
            stop!("{name:?} is not a permission name. Use up to 256 bytes without spaces.");
        }
        let mut known = self.known.borrow_mut();
        let mut add = |name: String, object: Bound<'py, PyAny>| {
            let objects = known.entry(name).or_default();
            if !objects.iter().any(|one| one.is(&object)) {
                objects.push(object);
            }
        };
        if let Some(all) = permission.get_type().getattr_opt("_all")? {
            for other in all.try_iter()? {
                let other = other?;
                add(other.extract()?, other);
            }
        }
        add(name.clone(), permission.clone());
        if known.len() > MOST_PERMISSIONS {
            stop!("an app has at most {MOST_PERMISSIONS} permissions. Use fewer.");
        }
        Ok(name)
    }

    /// With roles or rules every route says who may call it.
    fn strict(&self) -> bool {
        self.stored.is_some() || !self.roles.is_empty() || !self.rules.is_empty()
    }

    /// The rule classes of the app, which become providers.
    pub fn rules(&self) -> &[RuleClass<'py>] {
        &self.rules
    }

    /// Whether the permission is asked in the database for each request: a `Can`
    /// of it says `fresh=True`. Asked once for each route while it is planned.
    pub fn fresh(&self, permission: &str) -> PyResult<bool> {
        let fresh = self.marked_fresh(permission)?;
        if !fresh {
            self.planned_open.borrow_mut().insert(permission.into());
        } else if self.stored.is_none() {
            stop!("{permission:?} has fresh=True, which asks the stored roles. Give Access(stored=StoredRoles()).");
        }
        Ok(fresh)
    }

    fn marked_fresh(&self, permission: &str) -> PyResult<bool> {
        for object in self.known.borrow().get(permission).into_iter().flatten() {
            if object.getattr_opt("fresh")?.is_some_and(|fresh| fresh.is_truthy().unwrap_or(true)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The rule classes with `allow`, which are asked for each request.
    pub fn rules_of(&self, permission: &str) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let mut found = Vec::new();
        for class in self.of(permission) {
            if class.hasattr("allow")? {
                found.push(class.clone());
            }
        }
        Ok(found)
    }

    /// Whether a rule of this permission says with `only` which rows it sees.
    pub fn filters(&self, permission: &str) -> PyResult<bool> {
        for class in self.of(permission) {
            if class.hasattr("only")? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn of<'a>(&'a self, permission: &'a str) -> impl Iterator<Item = &'a Bound<'py, PyAny>> {
        let rules = self.rules.iter();
        rules
            .filter(move |one| one.permissions.iter().any(|name| name == permission))
            .map(|one| &one.class)
    }

    /// The object to load the rules of `only` from, and whether it has any.
    pub fn row_rules(&self) -> PyResult<(Option<Py<PyAny>>, bool)> {
        let mut found = false;
        for rule in &self.rules {
            found |= rule.class.hasattr("only")?;
        }
        Ok((self.object.as_ref().map(|one| one.clone().unbind()), found))
    }

    /// Takes in the `allow=` of work: its rules of `only` count for each run. The
    /// module checks the permission itself when the work is asked for.
    pub fn work(&self, allow: &Bound<'py, PyAny>) -> PyResult<()> {
        if let Ok(name) = allow.extract::<String>() {
            // A `Can` brings its rules, also without roles and rules in Access: a
            // rule that is not in `Access(rules=...)` then stops the start.
            if self.given || self.strict() || allow.get_type().hasattr("__vector_can__")? {
                self.learn(allow)?;
            }
            self.worked.borrow_mut().insert(name);
        }
        Ok(())
    }

    /// Reads and checks `allow=` of a route.
    pub fn route(&self, place: &str, public: bool, allow: Option<&Bound<'py, PyAny>>) -> PyResult<Said> {
        let mut said = Said::default();
        if let Some(allow) = allow {
            if public {
                stop!("{place}: use either public=True or allow, because a permission needs a caller");
            }
            let class = allow.get_type();
            said.can = class.hasattr("__vector_can__")?;
            said.signed_in = said.can && allow.getattr("signed_in")?.is_truthy()?;
            if !said.signed_in {
                let Ok(name) = allow.extract::<String>() else {
                    stop!("{place}: allow is a permission name, such as OrderCan.READ, or SIGNED_IN");
                };
                if !valid_permission(&name) {
                    stop!("{place}: allow is a permission name up to 256 UTF-8 bytes without whitespace or controls");
                }
                said.permission = Some(name);
            }
        }
        if said.can && !said.signed_in && !self.given {
            stop!("{place} needs a permission of a Can class, but the app has no Access. {HOW}");
        }
        // Also without roles and rules in Access: a rule that the class of this
        // permission has must not be left out.
        if let Some(allow) = allow
            && said.can
            && !said.signed_in
        {
            self.learn(allow)?;
        }
        if !self.strict() {
            return Ok(said);
        }
        if let Some(name) = &said.permission {
            if self.roles.iter().any(|(role, _)| role == name) {
                stop!("{place}: allow names the role {name}. Name a permission, such as OrderCan.READ.");
            }
            self.known.borrow_mut().entry(name.clone()).or_default();
            self.used.borrow_mut().insert(name.clone());
        } else if !public && !said.signed_in {
            stop!(
                "{place} does not say who may call it. Set allow=..., such as OrderCan.READ, \
                 allow=SIGNED_IN for everybody with a token, or public=True"
            );
        }
        Ok(said)
    }

    /// After all routes: every rule that the code declares is in `Access`, and
    /// every rule in `Access` is asked by a route.
    pub fn finish(&self) -> PyResult<()> {
        let known = self.known.borrow();
        let objects = known.iter().flat_map(|(name, objects)| objects.iter().map(move |one| (name, one)));
        for (name, object) in objects {
            // A plain text that a role or a route names has no rules of its own.
            let Some(declared) = object.getattr_opt("_rules")? else {
                continue;
            };
            for class in declared.try_iter()? {
                let class = class?;
                if !self.rules.iter().any(|one| one.class.is(&class)) {
                    stop!(
                        "{} is a rule for {name:?}, but it is not in Access(rules=...). Add it there.",
                        type_name(&class)
                    );
                }
            }
        }
        // A route that named it as a text, before the app knew that it is fresh.
        for name in self.planned_open.borrow().iter() {
            if self.marked_fresh(name)? {
                stop!("{name:?} has fresh=True, but a route names it as a text. Name the Can there, such as OrderCan.READ.");
            }
        }
        let used = self.used.borrow();
        let worked = self.worked.borrow();
        for rule in &self.rules {
            // Work asks no `allow` method, so only a rule without one counts there.
            let in_work = !rule.class.hasattr("allow")?;
            let asked = |name: &String| used.contains(name) || in_work && worked.contains(name);
            if let Some(name) = rule.permissions.iter().find(|name| !asked(name)) {
                stop!(
                    "no route asks for {name:?}, so the rule {} would never be asked. Name it in allow=, \
                     or remove it from the rule.",
                    type_name(&rule.class)
                );
            }
        }
        Ok(())
    }

    /// What the module `roles` needs of the code, with stored roles. Ask after
    /// every route was read.
    pub fn stored_code(&self) -> Option<StoredCode> {
        let known = self.known.borrow().keys().cloned().collect();
        let code = |refresh_ms| StoredCode { refresh_ms, roles: self.roles.clone(), known };
        self.stored.map(code)
    }

    /// The role table of the engine, when the app has roles. Roles of the code
    /// never get old. Rules alone need no table.
    pub fn table(&self) -> Option<AccessTable> {
        // Stored roles: everybody is refused until their module has loaded them.
        if self.stored.is_some() {
            return Some(AccessTable::default());
        }
        if self.roles.is_empty() {
            return None;
        }
        let mut roles = Roles::default();
        for (name, permissions) in &self.roles {
            roles.name(name, permissions);
        }
        let table = AccessTable::default();
        table.replace(roles, None);
        Some(table)
    }
}

/// An `Access` or a rule in the module of a unit that the app does not get would be
/// left out without a word. That must not happen.
fn check_modules<'py>(
    tools: &Tools<'py>,
    units: &[Bound<'py, PyAny>],
    given: Option<&Bound<'py, PyAny>>,
    rules: &[RuleClass<'py>],
) -> PyResult<()> {
    let modules = tools.py.import("sys")?.getattr("modules")?;
    // Nobody has imported it, so there is no Access and no rule to find.
    if modules.call_method1("get", ("vector2.roles",))?.is_none() {
        return Ok(());
    }
    let mut seen = HashSet::new();
    for unit in units {
        let name = module_of(unit);
        if !seen.insert(name.clone()) {
            continue;
        }
        let module = modules.call_method1("get", (name,))?;
        let Ok(values) = module.getattr("__dict__") else {
            continue;
        };
        // A copy: reading a hint may import, which changes the module.
        for (word, value) in values.cast::<PyDict>()?.copy()?.iter() {
            let ignored = match is_access(&value)? && !value.is_instance_of::<PyType>() {
                true => given.is_none_or(|given| !given.is(&value)),
                false => returns_access(tools, &value)? && value.hasattr("__vector_provider__")?,
            };
            if let Ok(class) = value.cast::<PyType>()
                && class.getattr("__dict__")?.contains("__vector_rule__")?
                && !rules.iter().any(|rule| rule.class.is(class))
            {
                stop!(
                    "{} in {} is a rule that is not in Access(rules=...). Add it there.",
                    word.str()?,
                    module_of(unit)
                );
            }
            if ignored {
                stop!("{} in {} is an Access that the app does not get. {HOW}", word.str()?, module_of(unit));
            }
        }
    }
    Ok(())
}
