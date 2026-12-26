//! unit -> service -> repo, and nothing asks for a unit.

use v2_inject::{Kind, Role};

use crate::world::{app, every, want};

#[test]
fn a_unit_asks_a_service_that_asks_a_repo() {
    let mut app = app();
    let (repo, repo_source) = app.class("Repo", &[], &[]);
    let (service, service_source) = app.class("Service", &[], &[want("repo", repo)]);
    app.role(repo_source, Role::Repo);
    app.role(service_source, Role::Service);
    let unit = app.unit("Shop", &[want("service", service), want("repo", repo)]);
    assert_eq!(
        app.start(&[unit]),
        [
            "Repo",
            "Service repo=Repo",
            "Shop service=Service repo=Repo"
        ]
    );
}

#[test]
fn a_repo_cannot_ask_a_service() {
    let mut app = app();
    let (service, service_source) = app.class("Service", &[], &[]);
    let (repo, repo_source) = app.class("Repo", &[], &[want("service", service)]);
    app.role(service_source, Role::Service);
    app.role(repo_source, Role::Repo);
    let unit = app.unit("Shop", &[want("repo", repo)]);
    assert!(
        app.error(&[unit])
            .contains("is a @repo, but it asks for the service Service.")
    );
}

#[test]
fn a_provider_is_no_way_around_the_order() {
    let mut app = app();
    let (service, service_source) = app.class("Service", &[], &[]);
    let (mailer, _) = app.class("Mailer", &[], &[want("service", service)]);
    let (repo, repo_source) = app.class("Repo", &[], &[every("mailers", mailer)]);
    app.role(service_source, Role::Service);
    app.role(repo_source, Role::Repo);
    let unit = app.unit("Shop", &[want("repo", repo)]);
    assert!(
        app.error(&[unit])
            .contains("asks for the service Service through Mailer.")
    );
}

#[test]
fn a_provider_cannot_ask_a_unit() {
    let mut app = app();
    let stock = app.ty("Stock", &[]);
    let stock_unit = app.source("Stock", Kind::Unit, stock, &[]);
    let (clock, _) = app.class("Clock", &[], &[want("stock", stock)]);
    let unit = app.unit("Orders", &[want("clock", clock)]);
    assert!(app.error(&[unit, stock_unit]).contains("is a unit."));
}
