//! PyO3 bridge: `vector2._native`.

mod access;
mod certificate;
mod client;
mod dashboard;
mod database;
mod encode;
mod extension;
mod fanout;
mod graphql;
mod inbox;
mod jwt;
mod kernels;
mod login;
mod oidc;
mod page;
mod pipe;
mod profile;
mod pulse;
mod reply;
mod schema;
mod server;
mod sqlguard;
mod vault;
mod wake;

use pyo3::prelude::*;

#[pymodule(gil_used = false)]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(dashboard::draw_dashboard, m)?)?;
    m.add_function(wrap_pyfunction!(dashboard::run_dashboard, m)?)?;
    kernels::register(m)?;
    m.add_function(wrap_pyfunction!(certificate::dev_certificate, m)?)?;
    m.add_function(wrap_pyfunction!(client::call, m)?)?;
    m.add_function(wrap_pyfunction!(schema::check, m)?)?;
    m.add_function(wrap_pyfunction!(schema::text_fits, m)?)?;
    m.add_function(wrap_pyfunction!(vault::new_key, m)?)?;
    m.add_function(wrap_pyfunction!(vault::seal, m)?)?;
    m.add_function(wrap_pyfunction!(vault::unseal, m)?)?;
    m.add_function(wrap_pyfunction!(server::open_group, m)?)?;
    m.add_function(wrap_pyfunction!(server::open_tcp_group, m)?)?;
    m.add_function(wrap_pyfunction!(server::open_route_rates, m)?)?;
    m.add_function(wrap_pyfunction!(server::end_with_parent, m)?)?;
    m.add_function(wrap_pyfunction!(encode::encode, m)?)?;
    m.add_function(wrap_pyfunction!(encode::stored_json, m)?)?;
    m.add_function(wrap_pyfunction!(sqlguard::guard_sql, m)?)?;
    m.add_function(wrap_pyfunction!(sqlguard::guarded_columns, m)?)?;
    m.add_function(wrap_pyfunction!(profile::start_profile, m)?)?;
    m.add_function(wrap_pyfunction!(profile::stop_profile, m)?)?;
    m.add_class::<encode::Json>()?;
    m.add_class::<fanout::Fanout>()?;
    m.add_class::<fanout::Encoded>()?;
    m.add_class::<extension::NativeExtension>()?;
    m.add_class::<database::Database>()?;
    m.add_class::<database::Reader>()?;
    m.add_class::<oidc::Oidc>()?;
    m.add_class::<access::RoleTable>()?;
    m.add_class::<login::SigningKey>()?;
    m.add_class::<login::ApiKeys>()?;
    m.add_function(wrap_pyfunction!(login::verify_signature, m)?)?;
    m.add_class::<pulse::Pulse>()?;
    m.add_class::<pulse::Trace>()?;
    m.add_class::<server::Server>()
}
