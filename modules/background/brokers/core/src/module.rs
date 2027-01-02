//! The module that every broker exports: its instance and its two services.

use std::marker::PhantomData;
use std::sync::Arc;

use v2_sdk::{Args, Error, Host, Module, Service, Settings, settings};

use crate::link::Driver;
use crate::run::{self, Core};
use crate::settings::Config;

/// The settings of the broker `D`.
pub struct BrokerSettings<D>(pub(crate) Config, PhantomData<fn() -> D>);

impl<D: Driver> Settings for BrokerSettings<D> {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let config = Config::from_pairs(D::NAME, D::KEYS, settings::pairs(D::NAME, args)?)?;
        D::check(&config)?;
        if let Some(key) = D::GROUP {
            config.own_name(key, !config.receive.is_empty())?;
        }
        Ok(Self(config, PhantomData))
    }
}

/// `export_module!(BrokerModule<MyDriver>)` makes a broker module.
pub struct BrokerModule<D>(PhantomData<fn() -> D>);

impl<D: Driver> Module for BrokerModule<D> {
    type Settings = BrokerSettings<D>;
    type Instance = Arc<Core<D>>;

    const NAME: &'static str = D::NAME;
    const RELEASE: &'static str = D::RELEASE;
    const SERVICES: &'static [Service<Arc<Core<D>>>] =
        &[Service::later(D::LOAD, run::load::<D>), Service::later(D::READY, run::ready::<D>)];

    fn open(settings: BrokerSettings<D>, host: &Host) -> Result<Arc<Core<D>>, Error> {
        Core::open(settings.0, host).map(Arc::new)
    }
}
