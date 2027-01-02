//! The command line.

use std::path::PathBuf;

use crate::platform::Platform;

pub const HELP: &str = "vector2 build: one package of the app, for a server.

  build [release|uat|dev]     the flavor that the package starts with; release without a word
  build --platform NAME       linux-x86_64 or windows-x86_64; this computer's kind without it
  build --out DIR             where the package goes; dist without it
  build --json                one line for a program

release and uat are small and closed. dev is quick to make and keeps everything:
it is for a computer of your team, not for a public server.
Settings, if you need any: [build] leave_out and platform in vector.toml.
Exit codes: 0 made, 1 not made, 2 made, but it did not start on this computer.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub flavor: String,
    pub platform: Option<Platform>,
    pub out: PathBuf,
    pub json: bool,
}

/// # Errors
/// The command line is wrong. The text says what to change.
pub fn parse(words: &[String]) -> Result<Args, String> {
    let (mut flavor, mut platform, mut out, mut json) = (None, None, None, false);
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (word.as_str(), None),
        };
        let mut value = |what: &str| {
            let value = inline.clone().or_else(|| words.next().cloned());
            value.filter(|text| !text.is_empty() && !text.starts_with("--")).ok_or_else(|| format!("{name} needs {what}"))
        };
        match name {
            "--platform" => platform = Some(Platform::parse(&value("a name, such as linux-x86_64")?)?),
            "--out" => out = Some(PathBuf::from(value("a folder")?)),
            "--json" if inline.is_none() => json = true,
            "--json" => return Err("--json takes no value. Write --json".into()),
            _ if name.starts_with('-') => return Err(format!("unknown option {name}. See: vector2 build --help")),
            _ if !v2_config::FLAVORS.contains(&name) => {
                return Err(format!("there is no flavor {name:?}. Use release, uat or dev"));
            }
            _ if flavor.is_some() => return Err("one flavor for each package. Run vector2 build once for each".into()),
            _ => flavor = Some(name.to_owned()),
        }
    }
    Ok(Args {
        flavor: flavor.unwrap_or_else(|| "release".into()),
        platform,
        out: out.unwrap_or_else(|| PathBuf::from("dist")),
        json,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Args, String> {
        parse(&text.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn no_word_is_a_release_for_this_computer() {
        let args = read("").unwrap();
        assert_eq!((args.flavor.as_str(), args.platform, args.out.to_str(), args.json), ("release", None, Some("dist"), false));
        let args = read("uat --platform=windows-x86_64 --out made --json").unwrap();
        assert_eq!((args.flavor.as_str(), args.platform, args.out.to_str(), args.json), ("uat", Some(Platform::Windows), Some("made"), true));
    }

    #[test]
    fn a_wrong_word_says_what_to_use() {
        assert!(read("prod").unwrap_err().contains("release, uat or dev"));
        assert!(read("dev release").unwrap_err().contains("one flavor"));
        assert!(read("--image").unwrap_err().contains("unknown option --image"));
        for cut in ["--out", "--platform", "--out --json", "--out="] {
            assert!(read(cut).unwrap_err().contains("needs"), "{cut}");
        }
    }
}
