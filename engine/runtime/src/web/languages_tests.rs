use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};

use http::header::{VARY, WWW_AUTHENTICATE};
use http::{Method, StatusCode};
use v2_core::Error;
use v2_core::error::{invalid, problem_details};
use v2_schema::{Fault, Place, Problem};

use crate::{App, Service};

#[derive(Default)]
struct Catalog {
    choices: AtomicUsize,
}

impl LanguageCatalog for Catalog {
    fn choose(&self, accept: &str) -> Option<String> {
        self.choices.fetch_add(1, Ordering::Relaxed);
        match accept {
            "de" | "de-AT" | "en;q=0.2,de;q=0.9" => Some("de".into()),
            _ => None,
        }
    }

    fn message(&self, tag: &str, code: &str) -> Option<String> {
        match (tag, code) {
            ("de", "E_VALIDATION") => Some("Ungueltige Anfrage".into()),
            ("en", "E_UNAUTHORIZED") => Some("Sign in to continue".into()),
            _ => None,
        }
    }

    fn rule(&self, tag: &str, rule: &str, limit: Option<&str>) -> Option<String> {
        match (tag, rule, limit) {
            ("de", "min", Some(limit)) => Some(format!("mindestens {limit}")),
            _ => None,
        }
    }
}

fn languages(tags: &[&str], catalog: Arc<Catalog>) -> Arc<Languages> {
    let tags = tags.iter().map(|tag| (*tag).into()).collect();
    Arc::new(Languages::new(tags, catalog).expect("catalog"))
}

fn flag(response: &Response, header: &http::HeaderName) -> bool {
    response.headers.iter().any(|(name, _)| name == header)
}

fn values<'a>(response: &'a Response, header: &http::HeaderName) -> Vec<&'a str> {
    response.headers.iter().filter(|(name, _)| name == header)
        .map(|(_, value)| value.to_str().expect("test header")).collect()
}

#[test]
fn disabled_app_skips_the_shared_answer_hook() {
    let app = App::new(Vec::new()).expect("app");
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("de"));
    assert!(app.asked(&Method::GET, &headers).is_none());
}

#[test]
fn single_language_uses_the_fallback_without_negotiating() {
    let catalog = Arc::new(Catalog::default());
    let languages = languages(&["en"], catalog.clone());
    let app = App::new(Vec::new()).expect("app").with_languages(languages);
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("de"));
    let asked = app.asked(&Method::GET, &headers).expect("language context");
    let mut response = Response::from(Error::UnknownCaller);
    assert!(app.finish(asked, &mut response).is_none());
    assert_eq!(values(&response, &CONTENT_LANGUAGE), ["en"]);
    assert!(!flag(&response, &VARY));
    assert_eq!(catalog.choices.load(Ordering::Relaxed), 0);
}

#[test]
fn repeated_headers_share_one_bounded_header_budget() {
    let catalog = Arc::new(Catalog::default());
    let languages = languages(&["en", "de"], catalog.clone());
    let mut headers = HeaderMap::new();
    headers.append(ACCEPT_LANGUAGE, HeaderValue::from_static("en;q=0.2"));
    headers.append(ACCEPT_LANGUAGE, HeaderValue::from_static("de;q=0.9"));
    assert_eq!(&*languages.tag(languages.chosen(&headers)), "de");
    headers.append(ACCEPT_LANGUAGE, HeaderValue::from_str(&"x".repeat(512)).expect("header"));
    assert_eq!(&*languages.tag(languages.chosen(&headers)), "en");
    assert_eq!(catalog.choices.load(Ordering::Relaxed), 1);
}

#[test]
fn localizes_vector_and_problem_errors_without_changing_status_or_fields() {
    let app = App::new(Vec::new()).expect("app")
        .with_languages(languages(&["en", "de"], Arc::new(Catalog::default())));
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("de-AT"));
    for problem in [false, true] {
        let fault = Fault::with("max", 9, "must be positive");
        let response = invalid(&[
            Problem::new(Place::Body, "quantity", fault),
            Problem::new(Place::Body, "count", Fault::with("min", 1, "must be at least 1")),
        ]);
        let mut response = if problem { problem_details(response) } else { response };
        response = response.header(ETAG, HeaderValue::from_static("\"original\""))
            .header(CONTENT_LENGTH, HeaderValue::from_static("100"))
            .header(VARY, HeaderValue::from_static("Origin, ACCEPT-LANGUAGE"));
        let asked = app.asked(&Method::GET, &headers).expect("language context");
        assert!(app.finish(asked, &mut response).is_none());
        assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(values(&response, &CONTENT_LANGUAGE), ["de"]);
        assert_eq!(values(&response, &VARY), ["Origin, ACCEPT-LANGUAGE"]);
        assert!(!flag(&response, &ETAG));
        assert!(!flag(&response, &CONTENT_LENGTH));
        let output: Value = serde_json::from_slice(&response.body).expect("error body");
        let data = if problem { &output } else { &output["error"] };
        assert_eq!(data["code"], "E_VALIDATION");
        assert_eq!(data["fields"][0]["field"], "quantity");
        assert_eq!(data["fields"][0]["message"], "must be positive");
        assert_eq!(data["fields"][0]["rule"], "max");
        assert_eq!(data["fields"][0]["limit"], 9);
        assert_eq!(data["fields"][1]["message"], "mindestens 1");
        assert_eq!(data[if problem { "detail" } else { "message" }], "Ungueltige Anfrage");
    }
}

#[test]
fn a_missing_translation_uses_the_fallback_and_keeps_the_challenge() {
    let languages = languages(&["en", "de"], Arc::new(Catalog::default()));
    let mut response = Response::from(Error::UnknownCaller);
    languages.finish(Some(&HeaderValue::from_static("de")), &mut response);
    assert_eq!(values(&response, &CONTENT_LANGUAGE), ["en"]);
    assert_eq!(values(&response, &VARY), ["Accept-Language"]);
    assert_eq!(values(&response, &WWW_AUTHENTICATE), ["Bearer"]);
}

#[test]
fn a_handler_can_name_its_own_language() {
    let languages = languages(&["en", "de"], Arc::new(Catalog::default()));
    let mut response = Response::from(Error::UnknownCaller)
        .header(CONTENT_LANGUAGE, HeaderValue::from_static("fr"));
    let original = response.body.clone();
    languages.finish(Some(&HeaderValue::from_static("de")), &mut response);
    assert_eq!(values(&response, &CONTENT_LANGUAGE), ["fr"]);
    assert_eq!(response.body, original);
}

#[test]
fn an_error_without_a_catalog_entry_keeps_its_text_with_the_fallback_tag() {
    let languages = languages(&["en", "de"], Arc::new(Catalog::default()));
    let mut response = Response::from(Error::NotFound);
    let original = response.body.clone();
    languages.finish(Some(&HeaderValue::from_static("de")), &mut response);
    assert_eq!(response.body, original);
    assert_eq!(values(&response, &CONTENT_LANGUAGE), ["en"]);
    assert_eq!(values(&response, &VARY), ["Accept-Language"]);
}

#[test]
fn an_answer_that_was_not_translated_names_no_language() {
    let catalog = Arc::new(Catalog::default());
    let app = App::new(Vec::new()).expect("app").with_languages(languages(&["en", "de"], catalog.clone()));
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("de"));
    let asked = app.asked(&Method::GET, &headers).expect("language context");
    let mut response = Response::json(b"[1,2]".to_vec());
    assert!(app.finish(asked, &mut response).is_none());
    assert!(!flag(&response, &CONTENT_LANGUAGE));
    assert!(!flag(&response, &VARY));
    // Such an answer does not even ask the catalog.
    assert_eq!(catalog.choices.load(Ordering::Relaxed), 0);
}

#[test]
fn the_answer_of_a_handler_with_a_language_names_it() {
    let languages = languages(&["en", "de"], Arc::new(Catalog::default()));
    let mut response = Response::json(b"1".to_vec());
    languages.label(1, &mut response);
    assert_eq!(values(&response, &CONTENT_LANGUAGE), ["de"]);
    assert_eq!(values(&response, &VARY), ["Accept-Language"]);
    // Its error is named later, with the language of the message.
    let mut refused = Response::from(Error::UnknownCaller);
    languages.label(1, &mut refused);
    assert!(!flag(&refused, &CONTENT_LANGUAGE));
}
