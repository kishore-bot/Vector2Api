//! Fixture `who2`: a second module that says who a token belongs to.

#[path = "../../who/src/token.rs"]
mod token;

use v2_sdk::{Args, Error, Host, Module, NoSettings, Reply, Service};

pub struct Who2;

impl Module for Who2 {
    type Settings = NoSettings;
    type Instance = ();

    const NAME: &'static str = "who2";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<()>] = &[Service::now("identity.verify/1", verify)];

    fn open(_settings: NoSettings, _host: &Host) -> Result<(), Error> {
        Ok(())
    }
}

fn verify(_state: &(), args: Args<'_>) -> Result<Reply, Error> {
    token::verify("who2", args)
}

v2_sdk::export_module!(Who2);
