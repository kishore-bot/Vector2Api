//! Command line: `v2-pack NAME [--out DIR]`.

use std::path::PathBuf;

const USAGE: &str = "usage: v2-pack NAME [--out DIR]\n  NAME is the install name of a module, for example csv\n  --out DIR  where the wheel goes (default: dist/ at the repo root)";

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub name: String,
    pub out: Option<PathBuf>,
}

/// Reads the arguments after the program name. Any other shape is a usage error.
pub fn parse<I, S>(args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut name: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut iter = args.into_iter().map(|arg| -> String { arg.into() });
    while let Some(arg) = iter.next() {
        if arg == "--out" {
            let Some(dir) = iter.next() else {
                return Err(format!("--out needs a folder after it\n{USAGE}"));
            };
            if out.replace(PathBuf::from(dir)).is_some() {
                return Err(format!("--out was given twice\n{USAGE}"));
            }
        } else if arg.starts_with('-') {
            return Err(format!("unknown option {arg}\n{USAGE}"));
        } else if name.replace(arg).is_some() {
            return Err(format!("only one module name can be packed at a time\n{USAGE}"));
        }
    }
    let Some(name) = name else {
        return Err(format!("missing module name\n{USAGE}"));
    };
    Ok(Args { name, out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_only() {
        let args = parse(["csv"]).expect("a name alone is valid");
        assert_eq!(args, Args { name: "csv".into(), out: None });
    }

    #[test]
    fn name_and_out_in_any_order() {
        let args = parse(["--out", "wheels", "csv"]).expect("options may come first");
        assert_eq!(args.name, "csv");
        assert_eq!(args.out, Some(PathBuf::from("wheels")));
    }

    #[test]
    fn missing_name_is_an_error() {
        assert!(parse(Vec::<String>::new()).is_err());
    }

    #[test]
    fn unknown_option_is_an_error() {
        assert!(parse(["csv", "--force"]).is_err());
    }

    #[test]
    fn two_names_are_an_error() {
        assert!(parse(["csv", "geo"]).is_err());
    }
}
