//! Reads the words after `advise`.

use v2_config::FLAVORS;

use crate::target::Target;
use crate::texts;

/// `advise [TARGET] [--flavor F] [--json] [--show] [--status] [--key-stdin]`,
/// and `[--ask QUESTION | --talk-stdin]` for the assistant, `[--check N]`,
/// `[--allow | --forbid]` for Vector2 AI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advise {
    pub target: Target,
    pub flavor: String,
    pub json: bool,
    pub show: bool,
    pub status: bool,
    pub allow: Option<bool>,
    pub key_stdin: bool,
    pub ask: Option<String>,
    pub talk_stdin: bool,
    pub check: Option<usize>,
}

pub(crate) fn parse_advise(rest: &[String]) -> Result<Advise, String> {
    let mut target = None;
    let mut flavor = None;
    let [mut json, mut show, mut status, mut key_stdin, mut talk_stdin] = [false; 5];
    let mut ask = None;
    let mut allow = None;
    let mut check = None;
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => json = true,
            "--show" => show = true,
            "--status" => status = true,
            "--allow" => allow = Some(true),
            "--forbid" => allow = Some(false),
            "--key-stdin" => key_stdin = true,
            "--talk-stdin" => talk_stdin = true,
            "--check" => {
                let number = words.next().and_then(|word| word.parse().ok());
                check = Some(number.ok_or_else(|| texts::needs_value("--check"))?);
            }
            "--ask" => ask = Some(words.next().cloned().ok_or_else(|| texts::needs_value("--ask"))?),
            "--flavor" => flavor = Some(words.next().cloned().ok_or_else(|| texts::needs_value("--flavor"))?),
            word if word.starts_with("--flavor=") => flavor = word.strip_prefix("--flavor=").map(str::to_owned),
            word if word.starts_with('-') => return Err(texts::unknown_option(word, "advise")),
            word if target.is_some() => return Err(texts::extra_target(word)),
            word => target = Some(word.to_owned()),
        }
    }
    let flavor = flavor.unwrap_or_else(|| "dev".into());
    if !FLAVORS.contains(&flavor.as_str()) {
        return Err(texts::bad_flavor(&flavor));
    }
    let target = Target::parse(target.as_deref().unwrap_or("app.py"));
    Ok(Advise { target, flavor, json, show, status, allow, key_stdin, ask, talk_stdin, check })
}

#[cfg(test)]
mod tests {
    use super::parse_advise;

    #[test]
    fn the_words_of_advise() {
        let words = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
        let asked = parse_advise(&words("shop.py --show --flavor=uat --key-stdin")).unwrap();
        assert!(asked.show && asked.key_stdin && !asked.json && asked.flavor == "uat");
        assert_eq!(parse_advise(&words("--allow")).unwrap().allow, Some(true));
        assert_eq!(parse_advise(&words("--forbid")).unwrap().allow, Some(false));
        for wrong in ["a.py b.py", "--key abc", "--ask", "--check", "--check x", "--apply", "--flavor prod", "--flavor"] {
            assert!(parse_advise(&words(wrong)).is_err(), "{wrong}");
        }
    }
}
