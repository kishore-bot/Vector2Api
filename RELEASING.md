# How a version is made

For the people who look after Vector2API. Users find the plan in [SECURITY.md](SECURITY.md).

## When

| Kind | When | Number |
| --- | --- | --- |
| Urgent security | as soon as the correction is tested | `2.1.3` |
| Monthly update | second Tuesday, only corrections | `2.1.4` |
| Feature release | April and October, on that Tuesday | `2.2.0` |
| Test version | four weeks before a feature release | `2.2.0b1` |

## Where

In [`kishore-bot/Vector2Api`](https://github.com/kishore-bot/Vector2Api), and only there: PyPI
trusts its workflow, and its environment `pypi` asks for an approval. The workflow refuses to
upload from another repository.

## Steps

1. **Collect.** All changes are on `pre-release` and the checks of GitHub are green. Merge the
   monthly pull request of Dependabot, and look at **Security → Dependabot** and **Code scanning**.
2. **Number.** One command writes it everywhere, and says where:

   ```sh
   python -I bench/release/tool.py bump . 2.0.0b4
   cargo update --workspace --offline     # Cargo.lock follows
   ```

   For a stable version, also take out by hand what is said of the test version and of the
   planned day: `README.md`, `SECURITY.md`, `CHANGELOG.md`, `docs/start.md`, `docs/pypi.md`.

3. **Change notes.** Add `## 2.0.0b4` at the top of [CHANGELOG.md](CHANGELOG.md): first what
   people must do before they update, then what is new, then what was repaired. A hole that
   was closed is named with the version that had it. The release on GitHub shows this text.
4. **Check** that nothing was forgotten, then commit and push to
   `pre-release` of that repository:

   ```sh
   python -I bench/release/tool.py version .
   ```

5. **Try.** GitHub → Actions → **publish** → Run workflow, branch `pre-release`, `upload` off.
   It builds Linux and Windows, runs the tests and installs the result as a new user would.
   It takes some hours and publishes nothing.
6. **Publish.** The same with `upload` on. It waits for an approval in the environment `pypi`.
   Then the modules go to GitHub, the engine to PyPI, and the release opens. A number can be
   used once and never again.
7. **After it.** Move the branch `release` to the commit. In the documentation, chapters 0
   and 1 of the book name the version: change it, run chapter 1 again, then publish the
   site. Answer the issues that are closed with it. For a security hole, publish the advisory.

## When something goes wrong

- **Before PyPI has it:** delete the draft of the release on GitHub and start again.
- **PyPI has it, but it is broken:** "yank" it on PyPI, so that nobody gets it newly, and make
  the next number. Never try to replace a file.
- **The job `public` failed:** run only that job again.

## An urgent security correction

Work in a private advisory on GitHub (**Security → Advisories → New draft**) with a private
fork, so that nobody reads the hole before the correction is out. One correction, its test,
steps 2 to 6, then publish the advisory with thanks to whoever found it.
