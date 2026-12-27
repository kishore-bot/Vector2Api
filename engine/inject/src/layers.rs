//! The order of the files of a feature: unit, service, repo, model. A file
//! imports what stands below it, never what stands above it. `dto.py` holds what
//! comes in and goes out, and imports none of them. A unit answers with a DTO,
//! so it has no use for `model.py`.

use crate::imports::{Area, Broken, Home, Target, holder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Unit,
    Service,
    Repo,
    Model,
    Dto,
}

impl Layer {
    /// A file, or a folder of the same name. `models.py` is the older name.
    fn of(areas: &[Area], full: &str) -> Option<(usize, Self)> {
        let feature = holder(areas, full)?;
        let rest = full[areas[feature].package.len()..].strip_prefix('.')?;
        let layer = match rest.split('.').next()? {
            "unit" => Self::Unit,
            "service" => Self::Service,
            "repo" => Self::Repo,
            "model" | "models" => Self::Model,
            "dto" => Self::Dto,
            _ => return None,
        };
        Some((feature, layer))
    }

    /// Why a file of this layer does not import `other`, and what to do.
    fn refuses(self, other: Self) -> Option<&'static str> {
        use Layer::{Dto, Model, Repo, Service, Unit};
        Some(match (self, other) {
            (Unit, Model) => "Answer with a class of dto.py, and let the service or the repo use the table",
            (Service | Repo | Model | Dto, Unit) => "Move what both need into dto.py or the service",
            (Repo | Model | Dto, Service) => "Give the value to the function as a parameter",
            (Model | Dto, Repo) => "Call the repo from the service",
            (Dto, Model) => "Write the fields in dto.py: a class that names a table follows its columns",
            _ => return None,
        })
    }

    fn word(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Service => "service",
            Self::Repo => "repo",
            Self::Model => "model",
            Self::Dto => "dto",
        }
    }
}

/// An import against the order. With `apart`, another feature is the business of
/// `imports::check`; a monolith has the order over its features too.
pub fn check(areas: &[Area], home: &Home<'_>, target: Target<'_>, apart: bool) -> Option<Broken> {
    let Home::Feature(own, module) = home else {
        return None;
    };
    let (_, from) = Layer::of(areas, module)?;
    let (feature, to) = Layer::of(areas, target.full)?;
    if apart && feature != *own {
        return None;
    }
    let fix = from.refuses(to)?;
    Some(Broken {
        code: "border.direction",
        text: format!(
            "the {} of {} imports {}: the order is unit, service, repo, model, and dto stands \
             alone",
            from.word(),
            areas[*own].name,
            target.full
        ),
        fix: fix.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(module: &str, full: &str, apart: bool) -> bool {
        let areas: Vec<Area> = ["orders", "payments"]
            .iter()
            .map(|name| Area { name: (*name).into(), package: format!("features.{name}") })
            .collect();
        let own = holder(&areas, module).expect("a feature");
        check(&areas, &Home::Feature(own, module), Target { full }, apart).is_some()
    }

    #[test]
    fn a_file_imports_what_is_below_it_only() {
        let of = |layer: &str| format!("features.orders.{layer}");
        let allowed = [
            ("unit", "service"),
            ("unit", "repo"),
            ("unit", "dto"),
            ("service", "repo"),
            ("service", "model"),
            ("service", "dto"),
            ("repo", "model"),
            ("repo", "dto"),
            ("unit", "errors"),
            ("model", "dto"),
        ];
        let order = ["unit", "service", "repo", "model", "dto"];
        for from in order {
            for to in order {
                let fine = from == to || allowed.contains(&(from, to));
                assert_eq!(!found(&of(from), &of(to), true), fine, "{from} -> {to}");
            }
        }
        // A folder of the same name, and the older name of the file.
        assert!(found("features.orders.dto.new", "features.orders.models.Order", true));
        assert!(found("features.orders.unit", "features.orders.model.row.Order", true));
        assert!(!found("features.orders.units", "features.orders.model", true));
    }

    #[test]
    fn a_monolith_has_the_order_over_its_features() {
        let other = "features.payments.model.Row";
        assert!(found("features.orders.unit", other, false));
        assert!(!found("features.orders.unit", other, true));
    }
}
