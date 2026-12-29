//! Loads the library of an installed module, and reads its table. A library is
//! never unloaded: its functions and texts may still be in use.

use std::path::Path;
use std::ptr;
use std::slice;

use libloading::Library;
use v2_abi::{Answer, ENTRY, Entry, Head, Module, VERSION, service_kind};

use crate::answer::into_result;
use crate::error::LoadError;
use crate::manifest::{self, Manifest};
use crate::settings::Section;

/// The file name of the library in the module folder.
#[cfg(target_os = "windows")]
pub const LIBRARY: &str = "module.dll";
#[cfg(target_os = "macos")]
pub const LIBRARY: &str = "module.dylib";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const LIBRARY: &str = "module.so";

/// A module that is loaded and checked, but not opened. A module without a library
/// (`library = false`) has no table: it is never opened.
#[derive(Debug)]
pub struct Loaded {
    pub manifest: Manifest,
    pub(crate) module: Option<&'static Module>,
    /// The services of the table, in their order. A call names one by its place.
    pub services: Vec<String>,
    /// Which of the services give a flow.
    pub(crate) flows: Vec<bool>,
}

/// Loads `root/name/` (the installed folder of the module) and checks its table.
///
/// # Errors
/// The folder, the manifest, the library or the table is not right.
pub fn load(root: &Path, name: &str) -> Result<Loaded, LoadError> {
    let folder = root.join(name);
    if !folder.is_dir() {
        return Err(LoadError::NotInstalled { name: name.into() });
    }
    let manifest = manifest::read(&folder)?;
    if !manifest.library {
        return Ok(Loaded {
            manifest,
            module: None,
            services: Vec::new(),
            flows: Vec::new(),
        });
    }
    let place = folder.join(LIBRARY).display().to_string();
    // SAFETY: the library is a module of this engine, installed by `vector2
    // install`. Loading runs its initialisers, as with any plugin.
    let library =
        unsafe { Library::new(folder.join(LIBRARY)) }.map_err(|error| LoadError::Library {
            place: place.clone(),
            message: error.to_string(),
        })?;
    // SAFETY: the symbol has the signature of `Entry`, as the contract says.
    let entry: Entry =
        *unsafe { library.get::<Entry>(ENTRY.as_bytes()) }.map_err(|error| LoadError::Library {
            place: place.clone(),
            message: format!("no {ENTRY} function ({error})"),
        })?;
    // SAFETY: the function returns a table that lives as long as the program.
    let table = unsafe { entry() };
    // The library stays loaded for the rest of the program, so the table stays valid.
    std::mem::forget(library);
    let (module, services) = read_table(table, &manifest.name)?;
    let (services, flows) = services.into_iter().unzip();
    Ok(Loaded {
        manifest,
        module: Some(module),
        services,
        flows,
    })
}

/// The table, and each of its services with whether it gives a flow.
type Table = (&'static Module, Vec<(String, bool)>);

fn read_table(table: *const Module, name: &str) -> Result<Table, LoadError> {
    let refuse = |message: String| LoadError::Table {
        name: name.into(),
        message,
    };
    if table.is_null() {
        return Err(refuse("it returned no table".into()));
    }
    // SAFETY: `head` is the first field of every version of the table, and a table
    // is at least this large. The head is read before anything else is.
    let head = unsafe { ptr::read(table.cast::<Head>()) };
    if head.version != VERSION {
        return Err(refuse(format!(
            "it has contract version {}, this engine reads {VERSION}",
            head.version
        )));
    }
    if !head.fits::<Module>() {
        return Err(refuse(format!(
            "its table has {} bytes, too few",
            head.size
        )));
    }
    // SAFETY: the head fits, so the whole table is there.
    let module: &'static Module = unsafe { &*table };
    // SAFETY: the name is a text of the table, valid while the library is loaded.
    let found = unsafe { module.name.get() };
    if found != Some(name) {
        return Err(refuse(format!(
            "its table says the name {}, but the folder is {name}",
            found.unwrap_or("(broken text)")
        )));
    }
    let services = if module.services.is_null() || module.services_len == 0 {
        Vec::new()
    } else {
        // SAFETY: the table promises `services_len` entries at `services`.
        let items = unsafe { slice::from_raw_parts(module.services, module.services_len) };
        items
            .iter()
            .map(|service| {
                let flow = match service.kind {
                    service_kind::CALL => false,
                    service_kind::FLOW => true,
                    other => return Err(refuse(format!("a service has the unknown kind {other}"))),
                };
                // SAFETY: a service name is a text of the table, as above.
                unsafe { service.name.get() }
                    .map(|name| (name.to_owned(), flow))
                    .ok_or_else(|| refuse("a service name is not UTF-8".into()))
            })
            .collect::<Result<_, _>>()?
    };
    Ok((module, services))
}

impl Loaded {
    /// Runs the module's `check` with its settings. Opens nothing.
    ///
    /// # Errors
    /// The module refuses or fails the settings. The message is for the developer.
    pub fn check(&self, settings: &Section) -> Result<(), LoadError> {
        let Some(module) = self.module else {
            // No library, so no settings are read by it.
            return Ok(());
        };
        let name = self.manifest.name.clone();
        let refuse = |message: String| LoadError::Refused {
            name: name.clone(),
            message,
        };
        let ran = settings.with(|cell| {
            let mut out = Answer::EMPTY;
            // SAFETY: the table is valid; the cell lives during the call; `out` is written.
            unsafe { (module.check)(ptr::from_ref(cell), &raw mut out) };
            into_result(out)
        });
        match ran {
            Ok(Ok(answer)) => {
                drop(answer);
                Ok(())
            }
            Ok(Err(error)) => Err(refuse(error.message)),
            Err(_) => Err(refuse("the settings are too large for one call".into())),
        }
    }
}
