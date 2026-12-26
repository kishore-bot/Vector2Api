//! The checks of `[cors]` and `[compression]`.

use super::*;

fn config(text: &str) -> Config {
    Config::of_text(text, "dev").unwrap()
}

#[test]
fn an_origin_takes_one_form() {
    let text = "[cors]\norigins = [\"HTTPS://App.Example.com/\", \"https://app.example.com\", \"http://[::1]:8080\"]\n";
    let found = config(text).cors().unwrap().unwrap();
    assert_eq!(found.origins, ["https://app.example.com", "http://[::1]:8080"]);
    assert_eq!((found.methods, found.headers, found.max_age), (None, None, 600));
}

#[test]
fn an_origin_that_is_not_exact_is_refused() {
    for bad in [
        "app.example.com",
        "ftp://app.example.com",
        "https://app.example.com/path",
        "https://app.example.com?x=1",
        "https://app.example.com#frag",
        "https://user@app.example.com",
        "https://app.example.com:0",
        "https://app.example.com:99999",
        "https://*.example.com",
        "https://app example.com",
        "https://",
        "null",
    ] {
        let text = format!("[cors]\norigins = [\"{bad}\"]\n");
        assert!(config(&text).cors().is_err(), "{bad}");
    }
}

#[test]
fn no_origins_means_off_and_a_star_stands_alone() {
    assert_eq!(config("").cors().unwrap(), None);
    assert_eq!(config("[cors]\nmax_age = 5\n").cors().unwrap(), None);
    for bad in [
        "origins = [\"*\"]\ncredentials = true",
        "origins = [\"*\", \"https://a.example\"]",
        "origins = [\"https://a.example\"]\nmethods = [\"GET POST\"]",
        "origins = [\"https://a.example\"]\nheaders = [\"x:bad\"]",
        "origins = [\"https://a.example\"]\nexpose = [\"x bad\"]",
        "origins = [\"https://a.example\"]\nmax_age = 86401",
    ] {
        assert!(config(&format!("[cors]\n{bad}\n")).cors().is_err(), "{bad}");
    }
}

#[test]
fn compression_is_read_only_when_the_section_is_there() {
    assert_eq!(config("").compression().unwrap(), None);
    let found = config("[compression]\n").compression().unwrap().unwrap();
    assert_eq!(found, CompressionSettings::default());
    let found = config("[compression]\ncodings = [\"gzip\"]\nthreshold = 0\n");
    let found = { found }.compression().unwrap().unwrap();
    assert_eq!((found.threshold, found.codings), (0, vec!["gzip".to_owned()]));
    for bad in ["codings = [\"lz4\"]", "codings = [\"br\", \"br\"]", "threshold = -1"] {
        assert!(config(&format!("[compression]\n{bad}\n")).compression().is_err(), "{bad}");
    }
}
