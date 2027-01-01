//! Experimental OASF 1.2.0 base records and caller-filtered taxonomy entries.

use std::collections::BTreeMap;

use http::Uri;
use serde_json::json;
use v2_sdk::{Args, Error, Host, Module, NoSettings, Reply, Service, Val};

mod times;

struct Oasf;

impl Module for Oasf {
    type Settings = NoSettings;
    type Instance = ();
    const NAME: &'static str = "oasf";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<()>] = &[Service::now("oasf.record/1", record)];

    fn open(_: NoSettings, _: &Host) -> Result<(), Error> { Ok(()) }
}

v2_sdk::export_module!(Oasf);

fn invalid(message: &str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn text(args: Args<'_>, at: usize, max: usize) -> Result<&str, Error> {
    let value = args.text(at)?;
    if value.len() > max || value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(invalid("Give bounded, nonempty text."));
    }
    Ok(value)
}

fn locator(url: &str) -> bool {
    !url.contains(['\\', '#', '?', '@']) && url.parse::<Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https") && uri.host().is_some_and(|name| !name.is_empty())
            && uri.port_u16().is_none_or(|port| port == 443)
    })
}

fn taxonomy(name: &str) -> bool {
    name.split('/').all(|part| !part.is_empty()
        && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
}

fn record(_: &(), args: Args<'_>) -> Result<Reply, Error> {
    let asker = args.list(0).map_err(|_| Error::refused("E_FORBIDDEN", "Sign in to export an OASF record."))?;
    if asker.text(1)?.is_empty() || asker.text(2)?.is_empty() {
        return Err(Error::refused("E_FORBIDDEN", "Sign in to export an OASF record."));
    }
    let permissions = asker.list(3)?;
    let name = text(args, 1, 128)?;
    let version = text(args, 2, 32)?;
    let description = text(args, 3, 1000)?;
    let url = text(args, 4, 2048)?;
    if !locator(url) {
        return Err(invalid("Give a credential-free HTTPS locator."));
    }
    let created_at = times::utc_text(text(args, 5, 64)?).ok_or_else(|| invalid("Give an RFC 3339 creation time."))?;
    let authors = args.list(6)?;
    let skills = args.list(7)?;
    if authors.is_empty() || authors.len() > 16 || skills.len() > 32 {
        return Err(invalid("Give 1 to 16 authors and at most 32 skills."));
    }
    let authors = (0..authors.len()).map(|at| text(authors, at, 128)).collect::<Result<Vec<_>, _>>()?;
    let mut visible = BTreeMap::new();
    for at in 0..skills.len() {
        let skill = skills.list(at)?;
        let id = skill.int(0)?;
        let name = text(skill, 1, 128)?;
        let permission = text(skill, 2, 128)?;
        if !(1..=i64::from(i32::MAX)).contains(&id) || !taxonomy(name) {
            return Err(invalid("Give each skill an OASF taxonomy ID and name."));
        }
        if (0..permissions.len()).any(|at| permissions.text(at) == Ok(permission))
            && visible.insert(id, json!({"id":id, "name":name})).is_some()
        {
            return Err(invalid("Give each visible taxonomy skill a unique ID."));
        }
    }
    let skills: Vec<_> = visible.into_values().collect();
    let wire = json!({
        "schema_version":"1.2.0", "name":name, "version":version, "description":description,
        "authors":authors, "created_at":created_at, "skills":skills,
        "locators":[{"type":"url", "urls":[url]}],
    }).to_string();
    Ok(Val::from(wire).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_locator_and_taxonomy_syntax() {
        assert!(locator("https://catalog.example/agent"));
        assert!(!locator("https://user@catalog/agent"));
        assert!(!locator("http://catalog.example/agent"));
        assert!(taxonomy("images_computer_vision/image_segmentation"));
        assert!(!taxonomy("images_computer_vision//image_segmentation"));
    }

    #[test]
    fn creation_times_are_read_and_written_as_before() {
        let found: String = TIMES.iter().map(|given| format!("{given} => {:?}\n", times::utc_text(given))).collect();
        assert_eq!(found, include_str!("times.golden").replace('\r', ""));
    }

    const TIMES: [&str; 44] = [
        "2027-01-01T00:00:00Z",
        "2027-01-01t00:00:00z",
        "2027-01-01 00:00:00Z",
        "2027-01-01_00:00:00Z",
        "2027-01-01T00:00:00+00:00",
        "2027-01-01T00:00:00-00:00",
        "2027-01-01T02:30:00+02:00",
        "2026-12-31T23:00:00-05:30",
        "2027-01-01T00:00:00+23:59",
        "2027-01-01T00:00:00+24:00",
        "2027-01-01T00:00:00+0200",
        "2027-01-01T00:00:00+02",
        "2027-01-01T00:00:00\u{2212}02:00",
        "2027-01-01T00:00:00.1Z",
        "2027-01-01T00:00:00.100000Z",
        "2027-01-01T00:00:00.000001Z",
        "2027-01-01T00:00:00.000000Z",
        "2027-01-01T00:00:00.1234567Z",
        "2027-01-01T00:00:00.123456789999Z",
        "2027-01-01T00:00:00.Z",
        "2027-01-01T00:00:00,5Z",
        "2016-12-31T23:59:60Z",
        "2016-12-31T23:59:60.5+01:00",
        "2027-01-01T24:00:00Z",
        "2027-01-01T00:00Z",
        "2027-01-01T00:00:00",
        "2027-01-01",
        "20270101T000000Z",
        "2027-02-29T00:00:00Z",
        "2028-02-29T12:00:00Z",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59-01:00",
        "+002027-01-01T00:00:00Z",
        "2027-01-01T00:00:00Z[Europe/Berlin]",
        "2027-01-01T00:00:00+01:00[Europe/Berlin]",
        " 2027-01-01T00:00:00Z",
        "2027-01-01T12:00:60Z",
        "2027-01-01T00:00:61Z",
        "2027-01-01T00:00:00+02:60",
        "2027-01-01T00:00:00z ",
        "2027-13-01T00:00:00Z",
        "0000-01-01T00:00:00+01:00",
        "2027-01-01T00:00:00 +02:00",
        "2027-01-01T00:00:00+02:00:00",
    ];
}
