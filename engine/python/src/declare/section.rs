//! A class with `@settings`, filled from its section of `vector.toml`.

use pyo3::prelude::*;
use v2_config::{SectionType, free_section};
use v2_inject::{Kind, Provider, Role, Scope, TypeId};
use v2_schema::Type;

use super::build::Builder;
use super::marks::SECTION;
use super::tools::{module_of, own, type_name};
use super::world::{How, PyWorld};
use crate::errors::stop;

impl PyWorld<'_, '_> {
    pub(super) fn read_section(&mut self, ty: TypeId) -> PyResult<Option<Provider>> {
        let class = self.types[ty as usize].clone();
        let Some(section) = own(&class, SECTION)? else {
            return Ok(None);
        };
        let (py, name) = (self.tools.py, type_name(&class));
        let section: String = section.extract()?;
        if !free_section(&section) {
            stop!("{name}: '{section}' cannot be the name of a section for settings");
        }
        let shape = self.tools.shape(&class, &name)?;
        let secrets = match (&shape.ty, &shape.builder) {
            (Type::Object(fields), Builder::Object(_, builders, ..)) => {
                let fields = fields.iter().zip(builders);
                let secret = fields.filter(|(_, (_, build))| matches!(build, Builder::Secret));
                secret.map(|(field, _)| field.name.clone()).collect()
            }
            _ => stop!("{name}: @settings goes on a class with typed fields"),
        };
        let read = self.config.read(
            &section,
            &SectionType {
                class: name.clone(),
                ty: shape.ty,
                secrets,
            },
        );
        let data = read.map_err(crate::errors::from_core)?;
        let made = match shape.builder.data(py, &data) {
            Ok(made) => made,
            // The class checks itself.
            Err(error) => stop!("vector.toml [{section}]: {}", error.value(py)),
        };
        Ok(Some(Provider {
            source: self.source_id(&made, How::Returns),
            name,
            kind: Kind::Settings,
            gives: ty,
            scope: Scope::App,
            label: None,
            flavors: None,
            module: module_of(&class),
            origin: format!("vector.toml [{section}]"),
            waits: false,
            role: Role::Plain,
            feature: None,
        }))
    }
}
