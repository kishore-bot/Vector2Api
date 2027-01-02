//! Why each problem of `vector2 check` is bad, and the ways out. No AI and no key:
//! the engine knows its own rules. Circles and personal data bring their own words.

use v2_studio_format::{Fix, Problem};

/// Why it is bad in one line, then the ways out, the best first.
type Known = (&'static str, &'static [&'static str]);

/// For a code, or for the start of one that ends with a dot.
pub(crate) const TABLE: &[(&str, Known)] = &[
    ("access.public", ("Anybody on the network can call this way in, with no sign-in.",
        &["If that is meant, give it a rate= so that nobody can flood it.",
          "If not, remove public=True and name the permission in allow=."])),
    ("access.only", ("The rule of only on this model is not looked at here, so every row of the tenant is seen.",
        &["Name the permission of the rule in allow= of this way in.",
          "Read the table through a method that filters the rows of the caller."])),
    ("border.import", ("A feature that imports the inside of another cannot be changed or split off alone.",
        &["Ask for the other feature's contract from its api.py and add it to the constructor.",
          "Move what both features need into core/."])),
    ("border.core", ("core/ is used by every feature, so a feature imported there ties all of them to it.",
        &["Move the code that needs the feature into that feature.",
          "Move what core/ needs out of the feature and into core/."])),
    ("border.direction", ("The files of a feature depend in one order, so that each one can be tested with the ones below it.",
        &["Move the code to the file that may see what it needs.",
          "Pass the value in as an argument instead of importing it."])),
    ("border.models", ("A model is the shape of a table and belongs to one feature: others that read it break when it changes.",
        &["Answer with a data class in the api.py of the owner, and ask for it through the contract.",
          "Put the model in the feature that owns the table."])),
    ("border.table", ("An answer made of a table shows every column, also one that is added later and is private.",
        &["Declare a data class with only the fields that the caller may see, and answer with it."])),
    ("border.read", ("A file that cannot be read is not checked, so a broken border in it would not be seen.",
        &["Make the file readable for the user who runs the check, and check again."])),
    ("check.load", ("Nothing of the app can be checked before it can be loaded.",
        &["Read the error, mend that line and check again.",
          "Run `vector2 doctor` when the error is about the computer and not about your code."])),
    ("check.exit", ("Code that exits while it is imported stops every command of the engine.",
        &["Move the call of exit into a function that is not run at the import."])),
    ("cost.public", ("Anybody can call this as often as they like, and each call costs money.",
        &["Add rate= to the route, such as rate=Rate(5, per=\"minute\").",
          "Remove public=True, so that only a signed-in caller can reach it."])),
    ("db.query", ("A query may only read, so this call always ends with a 500 for the client.",
        &["Mark the method @command, when it is meant to write.",
          "Call a @db function that only reads."])),
    ("db.version", ("Two requests can read the same version, both pass the test and one change is lost.",
        &["Read the row with lock=True before you compare its version.",
          "Put the version into the condition of the update and look whether a row changed."])),
    ("explain.failed", ("Who may enter cannot be told for the ways that could not be read.",
        &["Mend the problems above first and check again."])),
    ("hook.unrun", ("A hook that never runs looks like protection that is not there.",
        &["Add the class of the hook to App(...) or ask for it from a unit.",
          "Remove the hook if nothing should run."])),
    ("hook.unlisted", ("A class that nothing lists is not made, so its hooks and listeners never run.",
        &["List the class in App(...), or ask for it from a unit that is listed."])),
    ("lock.database", ("A lock that cannot reach its database lets two workers do the same work.",
        &["Check the [db] settings of this flavor, then check again."])),
    ("mcp.route", ("An agent would get a tool that does not work, or one that is open to everybody.",
        &["Write the route in [mcp] as it is declared, in the list that fits it.",
          "Take the route out of [mcp]."])),
    ("module.command", ("The commands of the modules cannot be listed while this is wrong.",
        &["Run `vector2 list` to see the modules, and install the one that is missing with `vector2 install`."])),
    ("module.version", ("A module of an older version keeps the faults that the new one has closed, and may not fit the engine.",
        &["Run `vector2 update`: it brings all modules to the version of the engine."])),
    ("personal.", ("What looks personal and has no mark is in no export and no erase of a person's data.",
        &["Mark the field as personal, or with NotPersonal() when it is nothing of a person."])),
    ("python.syntax", ("Python cannot read the file, so none of the app loads.",
        &["Mend the syntax at this line."])),
    ("python.error", ("The app raised while it was imported, so none of it can be checked.",
        &["Read the error at this line and mend it.",
          "Move work that needs a database or the network out of the import into a start hook."])),
    ("startup.app", ("The engine does not start an app that is wired wrong, so no request is served.",
        &["Do what the text of the problem says, at this line.",
          "Run `vector2 explain` to read about the rule."])),
    ("setting.tls.", ("Callers cannot tell this server from another one without its certificate.",
        &["Set cert and key in [server] to the files of your certificate."])),
    ("setting.web.", ("A page of any origin could read the answers in the browser of a signed-in user.",
        &["List the exact origins of your pages in [cors]."])),
    ("setting.secrets.", ("A secret that cannot be opened, or an old key that still opens values, is a risk at the start.",
        &["Copy the key of this flavor into .vector/keys/, or name its file in VECTOR_KEY_FILE.",
          "Run `vector2 secrets retire` once every server has the new key."])),
    ("setting.keys.", ("A short, known or old secret can be guessed or may have leaked.",
        &["Store a new long random value with `vector2 secrets set`.",
          "Renew the key of the vault with `vector2 secrets rotate`."])),
    ("setting.", ("A wrong setting stops the start, or makes the server behave in a way that you did not choose.",
        &["Mend the value in vector.toml; `vector2 config show` tells where each value comes from."])),
    ("", ("The engine refuses what it cannot run safely.",
        &["Do what the text of the problem says.", "Run `vector2 explain` to read about the rule."])),
];

/// The words for a code: the exact one, else the longest start that ends with a dot.
pub(crate) fn of(code: &str) -> Known {
    let exact = TABLE.iter().find(|(name, _)| *name == code);
    let start = || {
        TABLE.iter().find(|(name, _)| {
            (name.ends_with('.') || name.is_empty()) && code.starts_with(name)
        })
    };
    exact.or_else(start).map_or(TABLE[TABLE.len() - 1].1, |(_, known)| *known)
}

/// Gives the problem `why` and `ideas` when it has none. A `fix` that it has stays
/// the best idea, with its edits.
pub fn complete(problem: &mut Problem) {
    let (why, ideas) = of(&problem.code);
    if problem.why.is_none() {
        problem.why = Some(why.to_owned());
    }
    if problem.ideas.is_empty() {
        let own = problem.fix.clone();
        let known = ideas.iter().map(|text| Fix {
            text: (*text).to_owned(),
            edits: Vec::new(),
        });
        problem.ideas = own.into_iter().chain(known).collect();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use v2_studio_format::{Fix, Level, Problem};

    use super::{TABLE, complete, of};

    fn sources(folder: &Path, all: &mut String) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, all);
            } else if path.extension().is_some_and(|end| end == "rs") {
                all.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }

    /// Every code that the engine writes next to `problem(`, `warning(` or `code:`.
    #[test]
    fn every_code_of_the_engine_has_its_own_words() {
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut all = String::new();
        for part in ["python/src", "inject/src"] {
            sources(&engine.join(part), &mut all);
        }
        let mut codes = BTreeSet::new();
        for before in ["problem(\"", "warning(\"", "code: \"", "at_lines(\""] {
            for piece in all.split(before).skip(1) {
                let code = piece.split('"').next().unwrap_or_default();
                if code.contains('.') && !code.contains('{') && !code.starts_with("circle.") {
                    codes.insert(code.to_owned());
                }
            }
        }
        assert!(codes.len() > 12, "{codes:?}");
        let other = TABLE[TABLE.len() - 1].1.0;
        let missing: Vec<_> = codes.iter().filter(|code| of(code).0 == other).collect();
        assert!(missing.is_empty(), "no why and ideas for {missing:?}");
    }

    #[test]
    fn every_rule_of_the_settings_has_words() {
        use v2_config::rules::*;
        for rule in [SERVER_CERTIFICATE, CONFIG_INVALID, CORS_ANY_ORIGIN, SECRET_UNREADABLE, WEAK_SECRET, OLD_KEY, OLD_KEYS_KEPT] {
            let code = format!("setting.{}", rule.name);
            assert!(!of(&code).0.is_empty() && !of(&code).1.is_empty(), "{code}");
        }
    }

    #[test]
    fn a_fix_stays_the_first_idea_and_own_words_stay() {
        let mut one = Problem {
            code: "cost.public".into(),
            level: Level::Warning,
            text: "t".into(),
            at: None,
            fix: Some(Fix { text: "own fix".into(), edits: Vec::new() }),
            why: None,
            ideas: Vec::new(),
        };
        complete(&mut one);
        assert_eq!(one.ideas[0].text, "own fix");
        assert!(one.ideas.len() > 1 && one.why.as_deref().is_some_and(|why| why.contains("money")));
        let before = one.clone();
        complete(&mut one);
        assert_eq!(one.ideas.len(), before.ideas.len());
    }
}
