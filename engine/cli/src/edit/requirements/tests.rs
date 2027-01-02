//! What an update writes into a `pyproject.toml`, and that everything else stays.

use super::{LINUX, Updated, WINDOWS, add_beside, names, update};

const NEW: &str = "2.0.0b4";

fn address(name: &str, version: &str, system: &str) -> String {
    let file = name.replace('-', "_");
    format!("https://example.org/v{version}/{file}-{version}-py3-none-{system}.whl#sha256=ab")
}

/// Both lines of a module that is compiled for each system.
fn both(name: &str, version: &str) -> Vec<String> {
    vec![
        format!("{name} @ {} ; {LINUX}", address(name, version, "manylinux_2_28_x86_64")),
        format!("{name} @ {} ; {WINDOWS}", address(name, version, "win_amd64")),
    ]
}

fn released(name: &str) -> Option<Vec<String>> {
    match name {
        "vector2api" => Some(vec![format!("vector2api=={NEW}")]),
        "vector2api-db" => Some(vec![format!("{name} @ {}", address(name, NEW, "any"))]),
        _ => Some(both(name, NEW)),
    }
}

fn from_folder(name: &str) -> Option<Vec<String>> {
    Some(vec![format!("{name}=={NEW}")])
}

fn done(text: &str, specs: &dyn Fn(&str) -> Option<Vec<String>>) -> Updated {
    let done = update(text, NEW, specs).expect("updated");
    done.text.parse::<toml::Table>().expect("still TOML");
    done
}

fn changed(text: &str, specs: &dyn Fn(&str) -> Option<Vec<String>>) -> String {
    let done = done(text, specs);
    assert!(done.by_hand.is_empty(), "{done:?}");
    done.text
}

/// The app of `vector2 new`, with a second module, on both systems and with CRLF.
#[test]
fn every_list_is_updated_at_its_place_and_all_else_stays() {
    let of = |version: &str| {
        let [linux, windows] = [both("vector2api-testing", version), both("vector2api-login", version)];
        format!(
            "[project]  # mine\r\nname = \"shop\"\r\ndependencies = [\r\n    \"vector2api=={version}\", # the engine\r\n    \
             \"httpx>=1\",\r\n    \"vector2api-db @ {}\",\r\n    \"{}\", # L\r\n    \"{}\",\r\n]\r\n\r\n\
             [project.optional-dependencies]\r\nmore = ['vector2api[x]=={version}; python_version < \"3.16\"', \"b\"]\r\n\r\n\
             [dependency-groups]\r\nsmall = [\"pytest\"]\r\ndev = [\r\n    {{ include-group = \"small\" }},\r\n    \"{}\",\r\n    \
             # a comment\r\n    \"{}\",\r\n    \"pytest==9.2.0\",\r\n]\r\n[tool.x]\r\na=1",
            address("vector2api-db", version, "any"), windows[0], windows[1], linux[1], linux[0]
        )
    };
    assert_eq!(changed(&of("2.0.0b2"), &released), of(NEW));
    // Nothing to do: not a byte changes.
    assert_eq!(changed(&of(NEW), &from_folder), of(NEW));
}

#[test]
fn a_version_becomes_an_address_for_each_system_and_back() {
    let text = "[project]\ndependencies = [\n    \"vector2api==2.0.0b2\",\n    \"vector2api-login==2.0.0b2\", # in\n    \"z\",\n]\n";
    let lines = both("vector2api-login", NEW);
    let grown = changed(text, &released);
    assert_eq!(
        grown,
        format!("[project]\ndependencies = [\n    \"vector2api=={NEW}\",\n    \"{}\",\n    \"{}\", # in\n    \"z\",\n]\n", lines[0], lines[1])
    );
    let old = grown.replace(NEW, "2.0.0b3");
    assert_eq!(changed(&old, &from_folder), text.replace("2.0.0b2", NEW));
}

#[test]
fn a_marker_and_the_spelling_of_the_developer_stay() {
    let text = "[dependency-groups]\ndev = ['Vector2API_login == 2.0.0b2 ; python_version >= \"3.14\"']\n";
    assert_eq!(changed(text, &from_folder), text.replace("2.0.0b2", NEW));
    let once = changed(text, &released);
    assert!(once.contains(&format!("; ({LINUX}) and (python_version >= \\\"3.14\\\")")), "{once}");
    assert!(once.contains(&format!("; ({WINDOWS}) and (python_version >= \\\"3.14\\\")")), "{once}");
    assert_eq!(once.matches("Vector2API_login @ ").count(), 2, "{once}");
    // The next update finds its own lines again.
    let again = changed(&once.replace(NEW, "2.0.0b3"), &released);
    assert_eq!(again, once);
}

#[test]
fn lists_written_in_another_way_are_found_too() {
    for text in [
        "project.dependencies = [\"vector2api==2.0.0b2\"]\n",
        "[project]\n\"dependencies\" = [\n'vector2api==2.0.0b2']\n",
        "[project]\noptional-dependencies.a = [\"vector2api==2.0.0b2\"]\n",
        "dependency-groups = { dev = [\"vector2api==2.0.0b2\"] }\n",
        "[ project . 'optional-dependencies' ]\na = [ \"a\\\"b\", \"vector2api==2.0.0b2\" ]\n",
    ] {
        assert_eq!(changed(text, &released), text.replace("2.0.0b2", NEW));
    }
}

#[test]
fn what_cannot_be_edited_is_named() {
    let text = "[project]\ndependencies = [\"vector2api @ https://example.org/vector2api-2.0.0b2-cp315-cp315-win_amd64.whl\", \
                \"vector2api-gone==2.0.0b2\"]\n[tool.uv]\ndev-dependencies = [\"vector2api==2.0.0b2\"]\n";
    let gone = |name: &str| (name != "vector2api-gone").then(|| vec![format!("{name}=={NEW}")]);
    let done = done(text, &gone);
    assert_eq!(done.text, text);
    assert_eq!(done.by_hand.len(), 3, "{done:?}");
    assert!(done.by_hand[2].starts_with("tool.uv.dev-dependencies: vector2api==2.0.0b2"), "{done:?}");
    assert!(update("[project]\ndependencies = [\"vector2api==2.0.0b2\"\n", NEW, &released).is_err());
}

#[test]
fn a_range_is_left_and_named_when_it_may_forbid_the_version() {
    let text = "[project]\nkeywords = [\"vector2api\"]\ndependencies = [\"vector2api>=2.0.0b2\", \"vector2api<2.0.0b4\", \"vector2api-db ~= 2.0\", \
                \"vector2api-own @ git+https://example.org/own\", \"vector2apix==1\"]\n";
    let done = done(text, &released);
    assert_eq!(done.text, text);
    assert!(done.by_hand.is_empty() && done.open.len() == 3, "{done:?}");
}

#[test]
fn a_new_need_stands_beside_the_module_that_needs_it() {
    let text = "[project]\ndependencies = [\"a\"]\n[dependency-groups]\ndev = [\n  \"vector2api-mcp-client==2\",\n  \"b\"\n]\n";
    let grown = add_beside(text, "vector2api-mcp_client", &["x==1".into(), "y==1".into()]).expect("added");
    assert_eq!(grown, text.replace("==2\",\n", "==2\",\n  \"x==1\",\n  \"y==1\",\n"));
    assert_eq!(add_beside(text, "vector2api-db", &["x==1".into()]).expect("same"), text);
    assert_eq!(names(text).expect("names"), ["vector2api-mcp-client"]);
}
