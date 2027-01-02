//! The METADATA and WHEEL files of the `.dist-info` folder.
//! The core package is pinned exactly: every module has the same version as `vector2api`.

/// What METADATA needs from the module.
pub struct Metadata<'a> {
    /// The install name, for example `csv`.
    pub module: &'a str,
    pub version: &'a str,
    pub about: &'a str,
    /// Installable modules this one needs (services and parts are not listed).
    pub needs: &'a [String],
}

/// `vector2api_csv-2.0.0.dev0.dist-info`: the name with `_` for `-`, as wheels store it.
pub fn dist_info_dir(module: &str, version: &str) -> String {
    format!("vector2api_{}-{version}.dist-info", module.replace('-', "_"))
}

pub fn metadata_text(meta: &Metadata) -> String {
    let mut text = String::new();
    push(&mut text, "Metadata-Version", "2.4");
    push(&mut text, "Name", &format!("vector2api-{}", meta.module));
    push(&mut text, "Version", meta.version);
    push(&mut text, "Summary", meta.about);
    push(&mut text, "License-Expression", "Apache-2.0");
    push(&mut text, "Requires-Python", ">=3.13,<3.16");
    push(&mut text, "Requires-Dist", &format!("vector2api=={}", meta.version));
    for need in meta.needs {
        push(
            &mut text,
            "Requires-Dist",
            &format!("vector2api-{need}=={}", meta.version),
        );
    }
    text
}

pub fn wheel_text(tag: &str) -> String {
    let mut text = String::new();
    push(&mut text, "Wheel-Version", "1.0");
    push(&mut text, "Generator", "v2-pack");
    push(&mut text, "Root-Is-Purelib", "false");
    push(&mut text, "Tag", tag);
    text
}

fn push(text: &mut String, key: &str, value: &str) {
    text.push_str(key);
    text.push_str(": ");
    text.push_str(value);
    text.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_dist_pins_core_and_installable_needs() {
        let needs = vec!["db".to_string()];
        let text = metadata_text(&Metadata {
            module: "csv",
            version: "2.0.0.dev0",
            about: "Typed CSV in and out",
            needs: &needs,
        });
        assert!(text.contains("Name: vector2api-csv\n"));
        assert!(text.contains("Requires-Dist: vector2api==2.0.0.dev0\n"));
        assert!(text.contains("Requires-Dist: vector2api-db==2.0.0.dev0\n"));
        assert!(text.contains("License-Expression: Apache-2.0\n"));
        assert!(text.contains("Requires-Python: >=3.13,<3.16\n"));
    }

    #[test]
    fn dist_info_name_uses_underscores() {
        assert_eq!(dist_info_dir("my-mod", "2.0.0.dev0"), "vector2api_my_mod-2.0.0.dev0.dist-info");
    }

    #[test]
    fn wheel_file_has_the_tag() {
        let text = wheel_text("py3-none-any");
        assert!(text.contains("Root-Is-Purelib: false\n"));
        assert!(text.ends_with("Tag: py3-none-any\n"));
    }
}
