//! What the graph is told about contracts.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_inject::{Kind, Provider, Role, Scope, SourceId, TypeId, Want};

use super::contract::{ContractSpec, contracts_in, is_contract};
use super::tools::{module_of, type_name};
use super::world::{How, PyWorld};
use crate::errors::stop;

impl<'py> PyWorld<'_, 'py> {
    /// The provider that stands for a contract. None: the type is no contract.
    pub(super) fn contract_provider(&mut self, ty: TypeId) -> PyResult<Option<Provider>> {
        let class = self.types[ty as usize].clone();
        if !is_contract(&class)? {
            return Ok(None);
        }
        let name = type_name(&class);
        let Some(given) = self.contracts.get(&(class.as_ptr() as usize)) else {
            stop!(
                "{name} is a contract, but no service gives it. List the service in the Feature \
                 of its package, Feature(TheService), and name {name} as its base class."
            );
        };
        let (feature, module) = (given.giver.feature, module_of(&given.giver.class));
        Ok(Some(Provider {
            source: self.source_id(&class, How::Returns),
            name,
            kind: Kind::Contract,
            gives: ty,
            scope: Scope::App,
            label: None,
            flavors: None,
            origin: module_of(&class),
            module,
            waits: false,
            role: Role::Service,
            feature,
        }))
    }

    /// A contract wants the service that gives it.
    pub(super) fn contract_want(&mut self, provider: &Provider) -> Want {
        let contract = &self.sources[provider.source as usize].object;
        let given = &self.contracts[&(contract.as_ptr() as usize)];
        let service = given.giver.class.clone();
        Want {
            name: "service".into(),
            ty: self.type_id(&service),
            label: None,
            many: false,
            optional: false,
            argument: true,
        }
    }

    pub(crate) fn contract_spec(&self, source: SourceId) -> Arc<ContractSpec> {
        let contract = &self.sources[source as usize].object;
        self.contracts[&(contract.as_ptr() as usize)].spec.clone()
    }

    /// The service that has the contract, when it is not this one.
    pub(crate) fn remote_contract(&self, source: SourceId) -> Option<&str> {
        let contract = &self.sources[source as usize].object;
        self.contracts.get(&(contract.as_ptr() as usize))?.remote.as_deref()
    }

    pub(super) fn contract_names(&self, provider: &Provider) -> Vec<String> {
        let class = &self.sources[provider.source as usize].object;
        let found = contracts_in(class).unwrap_or_default();
        found.iter().map(type_name).collect()
    }
}
