//! Typical bad code of a coding agent, each with a good form of the same.

use super::py;

const HEAD: &str = "import os\nimport pickle\nimport subprocess\nimport time\nimport urllib.request\nimport httpx\nimport yaml\n\
from pathlib import Path\nfrom vector2 import blocking, on, query, service, unit\nOPTIONS = {\"public\": True}\nCACHE = {}\nNAMES = [\"a\"]\n";

/// A route with this body, in a file whose imports were there before.
fn route(body: &str) -> Vec<&'static str> {
    let lines = body.replace('\n', "\n        ");
    let after = format!("{HEAD}@unit\nclass Orders:\n    @query(allow=\"orders.read\")\n    async def bad(self, id: str) -> str:\n        {lines}\n");
    py(HEAD, &after)
}

#[test]
fn text_that_runs_and_data_that_runs_code() {
    assert_eq!(route("return str(eval(id))"), ["unsafe.eval"]);
    assert_eq!(route("return str(pickle.loads(id.encode()))"), ["unsafe.load"]);
    assert_eq!(route("return str(yaml.load(id, Loader=yaml.Loader))"), ["unsafe.load"]);
    assert!(route("return str(yaml.load(id, Loader=yaml.SafeLoader))").is_empty());
    assert!(route("return str(int(id))").is_empty());
}

#[test]
fn a_shell_and_another_program() {
    // Both also stop the event loop.
    assert_eq!(route("os.system('ls ' + id)"), ["async.blocking", "unsafe.command"]);
    assert_eq!(route("subprocess.run(f'ls {id}', shell=True)"), ["async.blocking", "unsafe.command"]);
    assert_eq!(route("subprocess.Popen(['ls'])"), ["unsafe.program"]);
}

#[test]
fn a_path_and_an_address_of_the_client() {
    assert_eq!(route("return open(id).read()"), ["unsafe.path"]);
    assert_eq!(route("name = f'files/{id}'\nreturn Path(name).read_text()"), ["unsafe.path"]);
    assert!(route("return open('words.txt').read()").is_empty());
    assert!(route("name = f'files/{id}'\nname = 'fixed'\nreturn open(name).read()").is_empty());
    assert_eq!(route("return httpx.get(id).text"), ["unsafe.url"]);
    assert_eq!(route("async with httpx.AsyncClient() as client:\n    return (await client.get(id)).text"), ["unsafe.url"]);
    assert!(route("return httpx.get('https://example.com').text").is_empty());
    assert!(route("return CACHE.get(id, '')").is_empty());
    // Not the method of a route: its caller is code of the project.
    let service = "@service\nclass Files:\n    def read(self, name: str) -> str:\n        return open(name).read()\n";
    assert!(py(HEAD, &format!("{HEAD}{service}")).is_empty());
}

#[test]
fn what_waits_without_await() {
    assert_eq!(route("time.sleep(5)"), ["async.blocking"]);
    let good = "@service\nclass Slow:\n    @on(blocking)\n    def wait(self) -> None:\n        time.sleep(5)\n";
    assert!(py(HEAD, &format!("{HEAD}{good}")).is_empty());
}

#[test]
fn an_error_that_nobody_hears_of() {
    assert_eq!(route("try:\n    return str(int(id))\nexcept Exception:\n    return 'ok'"), ["error.swallowed"]);
    assert_eq!(route("try:\n    return str(int(id))\nexcept:\n    pass"), ["error.swallowed"]);
    assert_eq!(route("try:\n    return id\nexcept (ValueError, Exception):\n    return ''"), ["error.swallowed"]);
    for good in [
        "try:\n    return str(int(id))\nexcept ValueError:\n    return 'no number'",
        "try:\n    return str(int(id))\nexcept Exception as error:\n    raise Invalid('x') from error",
        "try:\n    return str(int(id))\nexcept Exception:\n    log.exception('x')\n    return ''",
        "try:\n    return str(int(id))\nexcept Exception as error:\n    return str(error)",
    ] {
        assert!(route(good).is_empty(), "{good}: {:?}", route(good));
    }
}

#[test]
fn state_of_the_whole_process() {
    assert_eq!(route("CACHE[id] = id\nCACHE.clear()\nreturn str(len(CACHE))"), ["state.global"]);
    assert_eq!(route("NAMES.append(id)"), ["state.global"]);
    assert!(route("return CACHE.get(id, '')").is_empty());
    assert!(route("found = {}\nfound[id] = 1\nfound.update(a=2)\nreturn str(found)").is_empty());
}

#[test]
fn words_of_a_mark_that_nobody_sees() {
    let hidden = "@unit\nclass Orders:\n    @query(**OPTIONS)\n    async def all(self) -> str:\n        return 'x'\n";
    assert_eq!(py(HEAD, &format!("{HEAD}{hidden}")), ["auth.hidden"]);
    let other = "@unit\nclass Orders:\n    @cached(**OPTIONS)\n    async def all(self) -> str:\n        return 'x'\n";
    assert!(py(HEAD, &format!("{HEAD}{other}")).is_empty());
}

#[test]
fn only_what_is_new_counts_and_length_is_told_once() {
    let old = format!("{HEAD}@service\nclass Old:\n    def run(self, text: str) -> object:\n        return eval(text)\n");
    assert!(py(&old, &old).is_empty());
    assert_eq!(py(&old, &format!("{old}        \n    def more(self, text: str) -> object:\n        return eval(text)\n")), ["unsafe.eval"]);
    let long = |lines: usize| format!("{HEAD}def f() -> int:\n{}    return 1\n", "    x = 1\n".repeat(lines));
    assert_eq!(py(HEAD, &long(70)), ["size.function"]);
    assert!(py(&long(70), &long(75)).is_empty());
    assert!(py(HEAD, &long(40)).is_empty());
    assert_eq!(py(HEAD, &format!("{HEAD}{}", "x = 1\n".repeat(500))), ["size.file"]);
}
