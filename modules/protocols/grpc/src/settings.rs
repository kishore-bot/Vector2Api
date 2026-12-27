//! The section `[grpc]`. Every limit stands before any work.

use std::path::{Component, Path, PathBuf};

use v2_sdk::{Args, Error, Settings, Val, settings};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The folder of the app, from the engine.
    pub folder: String,
    /// The committed .proto file, inside the folder.
    pub proto: String,
    pub package: String,
    /// The most bytes of one message, in and out.
    pub max_message: usize,
    /// The most messages of one stream.
    pub max_messages: u64,
    /// Answer `grpc.health.v1.Health/Check`.
    pub health: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            folder: ".".into(),
            proto: "grpc.proto".into(),
            package: "app".into(),
            max_message: 1 << 20,
            max_messages: 10_000,
            health: true,
        }
    }
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[grpc] {message}"))
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self::default();
        for (key, value) in pairs {
            match (key.as_str(), value) {
                ("folder", Val::Text(folder)) => config.folder = folder,
                ("flavor", _) => {}
                ("proto", Val::Text(file)) => {
                    let inside = Path::new(&file).components().all(|part| matches!(part, Component::Normal(_)));
                    if !inside || !file.ends_with(".proto") {
                        return Err(refuse("proto must be a .proto file inside the app, such as \"grpc.proto\""));
                    }
                    config.proto = file;
                }
                ("package", Val::Text(package)) => {
                    if !package.split('.').all(crate::model::is_name) {
                        return Err(refuse("package must be names with dots, such as \"shop.v1\""));
                    }
                    if package.starts_with("grpc.") {
                        return Err(refuse("package grpc.* belongs to gRPC itself. Choose another"));
                    }
                    config.package = package;
                }
                ("max_message", Val::Int(bytes @ 1024..=16_777_216)) => {
                    config.max_message = usize::try_from(bytes).unwrap_or(1024);
                }
                ("max_messages", Val::Int(count @ 1..=1_000_000_000)) => {
                    config.max_messages = count.unsigned_abs();
                }
                ("health", Val::Bool(health)) => config.health = health,
                ("max_message", _) => return Err(refuse("max_message must be from 1024 to 16777216 bytes")),
                ("max_messages", _) => return Err(refuse("max_messages must be from 1 to 1000000000")),
                _ => {
                    return Err(refuse(format_args!(
                        "has {key}, or a value of the wrong type. Use proto, package, max_message, max_messages or health"
                    )));
                }
            }
        }
        Ok(config)
    }

    pub(crate) fn file(&self) -> PathBuf {
        Path::new(&self.folder).join(&self.proto)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs("grpc", args)?)
    }
}
