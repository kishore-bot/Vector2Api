//! The options of the MongoDB client for one entry. Nothing connects here: the
//! client opens its connections when the first request comes.

use mongodb::Client;
use mongodb::options::{ClientOptions, Credential, ServerAddress, Tls as WireTls, TlsOptions};

use crate::settings::{Settings, Tls};

/// The client options of one entry.
///
/// # Errors
/// The address or the certificate of the entry cannot be used.
pub fn options(settings: &Settings) -> Result<ClientOptions, String> {
    let credential = settings.password.as_ref().map(|password| {
        Credential::builder()
            .username(settings.user.clone())
            .password(password.expose().to_owned())
            .build()
    });
    let tls = match &settings.tls {
        Tls::Off => WireTls::Disabled,
        Tls::Auto => WireTls::Enabled(TlsOptions::builder().build()),
        Tls::Ca(path) => {
            if !path.is_file() {
                return Err(format!(
                    "[db{}{}]: the file of ca does not exist: {}. Give the path of the certificate",
                    if settings.entry.is_empty() { "" } else { "." },
                    settings.entry,
                    path.display()
                ));
            }
            WireTls::Enabled(TlsOptions::builder().ca_file_path(path.clone()).build())
        }
    };
    Ok(ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: settings.host.clone(),
            port: Some(settings.port),
        }])
        .max_pool_size(settings.pool)
        .server_selection_timeout(settings.wait)
        // The driver has no limit for the wait for a free connection: `driver` has it.
        .connect_timeout(settings.wait)
        .credential(credential)
        .tls(tls)
        .build())
}

/// A client for one entry. Creating it starts the background tasks of the driver,
/// so it must be called inside the runtime.
///
/// # Errors
/// The options are refused by the driver.
pub fn client(settings: &Settings) -> Result<Client, String> {
    let options = options(settings)?;
    Client::with_options(options).map_err(|error| format!("the MongoDB client cannot be made: {error}"))
}
