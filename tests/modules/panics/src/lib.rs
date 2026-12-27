//! Fixture `panics`: panics in `check`, in `open`, in a sync service and in an async
//! service. The settings text picks the place: "check", "open" or none. The services
//! always panic. The SDK must turn each panic into an answer.

use v2_sdk::{Args, Call, Error, Host, Module, Reply, Service, Settings, Work};
use v2_sdk::abi::Value;

pub struct Panics;

/// The settings: one `[key, value]` pair, `["place", "check"]` or `["place", "open"]`.
pub struct Place(String);

impl Settings for Place {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        match args.pair("place") {
            Some(Value::Text(place)) => Ok(Self(place.to_owned())),
            None => Ok(Self(String::new())),
            _ => Err(Error::refused("bad_settings", "the setting place must be text")),
        }
    }
}

impl Module for Panics {
    type Settings = Place;
    type Instance = ();

    const NAME: &'static str = "panics";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<()>] = &[Service::now("panics.now/1", now), Service::later("panics.later/1", later)];

    fn check(settings: &Place) -> Result<(), Error> {
        if settings.0 == "check" {
            panic!("check panicked");
        }
        Ok(())
    }

    fn open(settings: Place, _host: &Host) -> Result<(), Error> {
        if settings.0 == "open" {
            panic!("open panicked");
        }
        Ok(())
    }
}

fn now(_state: &(), _args: Args<'_>) -> Result<Reply, Error> {
    panic!("sync service panicked");
}

fn later(_call: Call<()>) -> Work {
    Box::pin(async move { panic!("async service panicked") })
}

v2_sdk::export_module!(Panics);
