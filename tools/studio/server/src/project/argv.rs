//! Every command line this server gives to `vector2`, in one place. No shell
//! reads them. A value from a setting or an answer that starts with `-` would
//! be read as an option, so it is refused.

fn value(text: &str) -> Result<String, String> {
    if text.is_empty() || text.starts_with('-') || text.contains(['\0', '\n', '\r']) {
        return Err(format!(
            "{text:?} cannot be used as a value on the command line"
        ));
    }
    Ok(text.to_string())
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_string()).collect()
}

/// The flavors of `vector.toml`.
pub fn flavor(text: &str) -> &'static str {
    match text {
        "uat" => "uat",
        "release" => "release",
        _ => "dev",
    }
}

pub fn version() -> Vec<String> {
    words(&["--version"])
}

/// `dev` for the flavor dev; the others have no reload.
pub fn serve(target: &str, flavor: &str) -> Result<Vec<String>, String> {
    let target = value(target)?;
    Ok(match self::flavor(flavor) {
        "dev" => words(&["dev", &target]),
        other => words(&["run", &target, "--flavor", other]),
    })
}

pub fn check(target: &str, flavor: &str) -> Result<Vec<String>, String> {
    Ok(words(&[
        "check",
        &value(target)?,
        "--flavor",
        self::flavor(flavor),
        "--json",
    ]))
}

/// `what`: `--status` or `--show`. `key`: it is on standard input.
pub fn advise(target: &str, flavor: &str, what: Option<&str>, key: bool) -> Result<Vec<String>, String> {
    let mut args = words(&["advise", &value(target)?, "--flavor", self::flavor(flavor), "--json"]);
    args.extend(what.map(str::to_owned));
    if key {
        args.push("--key-stdin".into());
    }
    Ok(args)
}

/// Try change `number` of the last answer in a copy. This runs its code.
pub fn check_change(target: &str, flavor: &str, number: usize) -> Result<Vec<String>, String> {
    let mut args = advise(target, flavor, None, false)?;
    args.extend(["--check".into(), number.to_string()]);
    Ok(args)
}

/// A question to the assistant; the talk is on standard input.
pub fn talk(target: &str, flavor: &str, what: Option<&str>) -> Result<Vec<String>, String> {
    let mut args = advise(target, flavor, what, false)?;
    args.push("--talk-stdin".into());
    Ok(args)
}

/// Answers only whether `format` is there.
pub fn format_probe() -> Vec<String> {
    words(&["format", "--help"])
}

pub fn format_all() -> Vec<String> {
    words(&["format", "--json"])
}

/// The text of the file `name` goes on standard input.
pub fn format_stdin(name: &str) -> Result<Vec<String>, String> {
    Ok(words(&["format", "--stdin", &value(name)?]))
}

pub fn explain(target: &str, flavor: &str) -> Result<Vec<String>, String> {
    let target = value(target)?;
    Ok(words(&[
        "explain",
        "--app",
        &target,
        "--flavor",
        self::flavor(flavor),
        "--json",
    ]))
}

pub fn pulse(target: &str, flavor: &str) -> Result<Vec<String>, String> {
    let target = value(target)?;
    let flavor = self::flavor(flavor);
    Ok(words(&[
        "pulse", "--follow", "--app", &target, "--flavor", flavor, "--json",
    ]))
}

/// Ten seconds of the profiler, in the folder of the app.
pub fn profiler() -> Vec<String> {
    words(&["profiler", "--seconds", "10", "--json"])
}

/// `what`: `list` or `dead`. Always the flavor dev: the tab works with no other.
pub fn jobs(target: &str, what: &str) -> Result<Vec<String>, String> {
    Ok(words(&["jobs", what, "--json", "--app", &value(target)?, "--flavor", "dev"]))
}

/// `what`: `retry` or `drop`.
pub fn job(target: &str, what: &str, id: &str) -> Result<Vec<String>, String> {
    let (id, target) = (value(id)?, value(target)?);
    Ok(words(&["jobs", what, &id, "--app", &target, "--flavor", "dev"]))
}

/// The tables, or the rows of one. What the page gave stays one word with its
/// option, so it is never read as another. Always the flavor dev.
pub fn rows(
    target: &str,
    table: Option<&str>,
    tenant: Option<&str>,
    after: Option<&str>,
    personal: bool,
) -> Result<Vec<String>, String> {
    let mut args = words(&["db", "rows"]);
    if let Some(table) = table {
        args.push(value(table)?);
    }
    for (option, given) in [("--tenant", tenant), ("--after", after)] {
        if let Some(given) = given {
            if given.contains(['\0', '\n', '\r']) {
                return Err(format!("{given:?} cannot be used as a value on the command line"));
            }
            args.push(format!("{option}={given}"));
        }
    }
    if personal {
        args.push("--personal".into());
    }
    args.extend(["--json".into(), "--app".into(), value(target)?, "--flavor".into(), "dev".into()]);
    Ok(args)
}

/// The body goes on standard input and the token in the environment.
pub fn call(
    method: &str,
    path: &str,
    url: &str,
    target: &str,
    flavor: &str,
) -> Result<Vec<String>, String> {
    if method.is_empty() || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(format!("{method:?} is not a method"));
    }
    if !path.starts_with('/') {
        return Err(format!("{path:?} is not a path"));
    }
    let (path, url, target) = (value(path)?, value(url)?, value(target)?);
    let flavor = self::flavor(flavor);
    if flavor != "dev" {
        return Err(format!(
            "Studio sends calls with the flavor dev only: vector2 call does not run in {flavor}. \
             Set the flavor of Studio to dev"
        ));
    }
    Ok(words(&[
        "call", method, &path, "--url", &url, "--app", &target, "--flavor", flavor, "--json",
    ]))
}

#[cfg(test)]
mod tests {
    use super::{call, check, serve};

    #[test]
    fn a_call_is_refused_before_it_is_asked_when_the_flavor_is_not_dev() {
        for flavor in ["release", "uat"] {
            let why = call("GET", "/a", "https://localhost", "app.py", flavor).expect_err(flavor);
            assert!(why.contains("dev only"), "{why}");
        }
        assert!(call("GET", "/a", "https://localhost", "app.py", "dev").is_ok());
    }

    #[test]
    fn a_value_is_never_an_option() {
        assert!(serve("--port=1", "dev").is_err());
        assert!(check("-x", "dev").is_err());
        assert!(call("GET", "a", "https://localhost", "app.py", "dev").is_err());
        assert!(call("get -x", "/a", "https://localhost", "app.py", "dev").is_err());
        assert_eq!(serve("app.py", "nonsense").expect("dev")[0], "dev");
        assert_eq!(serve("app.py", "release").expect("run")[0], "run");
    }
}
