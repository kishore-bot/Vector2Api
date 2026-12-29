//! The borders between features as they are written in the imports: a feature
//! reaches another one only through its `api` module, `core/` never names a
//! feature, and the tables of a feature stay private.
//!
//! The bridge reads the files. The rules are here, and they need no Python.

/// A feature that has a package of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub name: String,
    /// `features.orders`
    pub package: String,
}

/// The file that an import stands in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Home<'a> {
    /// A file of this feature, and the name of its module.
    Feature(usize, &'a str),
    Core,
}

/// One name that a file imports, as the full dotted name of what it reaches:
/// `from a.b import c` gives `a.b.c`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    pub full: &'a str,
}

/// What is wrong, and what to write instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    /// `border.import`, `border.core` or `border.models`.
    pub code: &'static str,
    pub text: String,
    pub fix: String,
}

/// `full` is `package` or below it.
fn inside(full: &str, package: &str) -> Option<usize> {
    let rest = full.strip_prefix(package)?;
    (rest.is_empty() || rest.starts_with('.')).then_some(package.len())
}

/// The feature whose package holds a name. The longest package wins.
pub fn holder(areas: &[Area], full: &str) -> Option<usize> {
    let found = areas
        .iter()
        .enumerate()
        .filter_map(|(at, area)| inside(full, &area.package).map(|length| (length, at)));
    found.max_by_key(|(length, _)| *length).map(|(_, at)| at)
}

/// `apart`: a feature reaches another one only through its `api` module.
/// `[shape] kind = "monolith"` switches that off, not the rule of `core/`.
pub fn check(areas: &[Area], home: &Home<'_>, target: Target<'_>, apart: bool) -> Option<Broken> {
    let full = target.full;
    match home {
        Home::Core => {
            let other = &areas[holder(areas, full)?];
            Some(Broken {
                code: "border.core",
                text: format!(
                    "core/ imports {full}, a part of the feature {}. core/ is shared code and \
                     never names a feature",
                    other.name
                ),
                fix: "Move what core/ needs into core/, or let the feature give it to core/ as an \
                      argument"
                    .into(),
            })
        }
        Home::Feature(own, module) => {
            if !apart {
                return None;
            }
            let other = holder(areas, full)?;
            let area = &areas[other];
            let rest = &full[area.package.len()..];
            if other != *own {
                if part_of(rest, ".api") {
                    return None;
                }
                let own = &areas[*own].name;
                let theirs = &area.name;
                let package = &area.package;
                return Some(match tables(rest) {
                    true => Broken {
                        code: "border.models",
                        text: format!(
                            "{own} imports {full}: the tables of the feature {theirs} are private"
                        ),
                        fix: format!(
                            "Ask {theirs} through a @contract of {package}.api, and import its \
                             types from there"
                        ),
                    },
                    false => Broken {
                        code: "border.import",
                        text: format!(
                            "{own} imports {full}. A feature reaches another one only through its \
                             api module"
                        ),
                        fix: format!(
                            "Put what {own} needs into {package}.api and write `from {package}.api \
                             import ...`"
                        ),
                    },
                });
            }
            // The api of a feature must not hand its tables to the others.
            let api = format!("{}.api", area.package);
            let in_api = inside(module, &api).is_some();
            (in_api && tables(rest)).then(|| Broken {
                code: "border.models",
                text: format!(
                    "the api of {} imports {full}, so others would get its tables",
                    area.name
                ),
                fix: "Write the types that others may use in api.py, and turn rows into them in \
                      the service"
                    .into(),
            })
        }
    }
}

/// The tables: `model.py`, or `models.py` as before.
fn tables(rest: &str) -> bool {
    part_of(rest, ".model") || part_of(rest, ".models")
}

/// `rest` is this part of a package, or below it.
fn part_of(rest: &str, part: &str) -> bool {
    inside(rest, part).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn areas() -> Vec<Area> {
        ["orders", "payments"]
            .iter()
            .map(|name| Area {
                name: (*name).into(),
                package: format!("features.{name}"),
            })
            .collect()
    }

    fn code(home: &Home<'_>, full: &str, apart: bool) -> Option<&'static str> {
        check(&areas(), home, Target { full }, apart).map(|one| one.code)
    }

    #[test]
    fn another_feature_is_reached_only_through_its_api() {
        let home = Home::Feature(0, "features.orders.service");
        for fine in [
            "features.payments.api",
            "features.payments.api.Price",
            "features.orders.models.Order",
            "features.paymentsx.service",
            "vector2.App",
        ] {
            assert_eq!(code(&home, fine, true), None, "{fine}");
        }
        for wrong in [
            "features.payments",
            "features.payments.service",
            "features.payments.apis",
            "features.payments.*",
        ] {
            assert_eq!(code(&home, wrong, true), Some("border.import"), "{wrong}");
            assert_eq!(code(&home, wrong, false), None, "{wrong}");
        }
        let models = "features.payments.models.Row";
        assert_eq!(code(&home, models, true), Some("border.models"));
    }

    #[test]
    fn core_names_no_feature_in_any_shape() {
        for apart in [true, false] {
            let found = code(&Home::Core, "features.orders.api", apart);
            assert_eq!(found, Some("border.core"));
            assert_eq!(code(&Home::Core, "core.money", apart), None);
        }
    }

    #[test]
    fn an_api_does_not_hand_out_tables() {
        let home = Home::Feature(1, "features.payments.api");
        let own = "features.payments.models.Row";
        assert_eq!(code(&home, own, true), Some("border.models"));
        assert_eq!(code(&home, "features.payments.model.Row", true), Some("border.models"));
        assert_eq!(code(&home, "features.orders.model", true), Some("border.models"));
        let service = Home::Feature(1, "features.payments.service");
        assert_eq!(code(&service, own, true), None);
    }
}
