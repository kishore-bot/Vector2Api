//! Goes through the methods of every unit, in order, and keeps each mistake.

use std::collections::HashMap;

use http::Method;
use pyo3::prelude::*;
use v2_inject::Provider;

use crate::checking;
use crate::errors::StartupError;
use super::{Draft, Handler, Wiring};
use super::path::shown;
use super::super::access::Access;
use super::super::guards::Chain;
use super::super::marks::{DOOR, OPERATION, UNIT, UnitMark};
use super::super::naming::Naming;
use super::super::tools::{Tools, own, type_name};
use super::super::version;

#[allow(clippy::too_many_arguments)] // One list for each thing that a unit inherits.
pub(crate) fn compile<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    // Modules are in use, so the routes are described for them.
    describe: bool,
    access: &Access<'py>,
    // `guards=` and `around=` of the app and of the feature of each unit.
    outer: &[Chain<'py>],
    // `answer=` of the feature of each unit, or of the app.
    wrappers: &[Option<Bound<'py, PyAny>>],
    // `json_names=` of the feature of each unit, or of the app.
    names_of: &[Option<String>],
) -> PyResult<Vec<Draft>> {
    let mut drafts: Vec<Draft> = Vec::new();
    let mut taken: HashMap<(Method, String), String> = HashMap::new();
    // `vector2 check` says what is wrong with every handler, not only the first.
    let mut failed = false;
    for (number, (provider, class)) in units.iter().enumerate() {
        let unit = own(class, UNIT)?.expect("a unit has its mark");
        let unit: UnitMark = unit.extract()?;
        let read = version::of(class).and_then(|version| {
            let (guards, around) = (Some(&unit.guards), Some(&unit.around));
            let own_chain = Chain::read(tools, &type_name(class), guards, around)?;
            Ok((version, outer[number].then(&own_chain)))
        });
        let (version, chain) = match read {
            Ok(read) => read,
            Err(error) => {
                checking::keep(&mut failed, error, class)?;
                continue;
            }
        };
        for name in class.dir()? {
            let name: String = name.extract()?;
            let member = tools.getattr_static.call1((class, &name))?;
            let plain = member
                .getattr_opt("__func__")?
                .unwrap_or_else(|| member.clone());
            let Some(mark) = plain.getattr_opt(OPERATION)? else {
                if plain.getattr_opt(DOOR)?.is_some() {
                    let error = StartupError::new_err(format!(
                        "{}.{name} is not a route, so nothing comes before or after it. Add \
                         @query or @command, or remove the mark.",
                        type_name(class)
                    ));
                    checking::keep(&mut failed, error, &plain)?;
                }
                continue;
            };
            let said = unit.json_names.as_deref().or(names_of[number].as_deref());
            let naming = Naming::read(said, &format!("{}.{name}", type_name(class)))?;
            tools.names.route.set(naming);
            tools.names.seen.take();
            let handler = Handler {
                tools,
                class,
                unit: &unit,
                version: version.as_ref(),
                number,
                feature: provider.feature,
                place: format!("{}.{name}", type_name(class)),
                name,
                function: member.clone(),
                mark: mark.extract()?,
                describe,
                access,
                chain: &chain,
                wrapper: wrappers[number].as_ref(),
            };
            let draft = match handler.compile(graph) {
                Ok(draft) => draft,
                Err(error) => {
                    let written = member.getattr_opt("__func__")?.unwrap_or_else(|| member.clone());
                    checking::keep(&mut failed, error, &written)?;
                    continue;
                }
            };
            let operation = &draft.operation;
            // `{id}` and `{name}` match the same requests.
            let place = (operation.method.clone(), shown(&operation.path));
            if let Some(other) = taken.insert(place, operation.name.clone()) {
                let error = StartupError::new_err(format!(
                    "{} and {other} both serve {} {}. Give one of them another path.",
                    operation.name, operation.method, operation.path
                ));
                let written = member.getattr_opt("__func__")?.unwrap_or_else(|| member.clone());
                checking::keep(&mut failed, error, &written)?;
                continue;
            }
            drafts.push(draft);
        }
    }
    checking::stop_if(failed)?;
    Ok(drafts)
}
