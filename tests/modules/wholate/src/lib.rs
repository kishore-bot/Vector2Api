//! Fixture `wholate`: says who a token belongs to only after a wait, which the
//! engine refuses, because a request cannot wait for it.

use v2_sdk::{Call, Error, Host, Module, NoSettings, Reply, Service, Val, Work};

pub struct WhoLate;

impl Module for WhoLate {
    type Settings = NoSettings;
    type Instance = ();

    const NAME: &'static str = "wholate";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<()>] = &[Service::later("identity.verify/1", verify)];

    fn open(_settings: NoSettings, _host: &Host) -> Result<(), Error> {
        Ok(())
    }
}

fn verify(_call: Call<()>) -> Work {
    Box::pin(async {
        // A good answer, so only its lateness can be the reason for the no.
        Ok(Reply::Value(Val::list([
            Val::from("t"),
            Val::from("u"),
            Val::list([]),
            Val::Null,
            Val::from(i64::MAX),
        ])))
    })
}

v2_sdk::export_module!(WhoLate);
