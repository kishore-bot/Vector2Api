# Security

## Report a weak point

**Please do not open a public issue for it.** Use the private form of GitHub:
[Report a vulnerability](https://github.com/kishore-bot/Vector2Api/security/advisories/new).
Only you and the maintainer can read it.

Say what you did, what happened, what an attacker gains, and the version
(`vector2 --version`), your system and your Python. A small app that shows it helps most.
Leave out real keys, passwords and data of people.

You get an answer in the same place. When the report is right, a corrected version comes
first and then a public notice, with your name if you want it.

## Versions that get corrections

| Version | Corrections |
| --- | --- |
| The newest 2.0 test version | yes |
| 1.0.0 and older | no |

From the stable 2.0.0 on, which is planned for 5 January 2027: the newest feature release
and the one before it. An urgent correction comes as soon as it is tested, the others on
the second Tuesday of each month.

## What belongs here

The engine, its modules, `vector2`, the VS Code extension and the release files. For
example: a check of a permission that can be passed by, a row of another tenant that can
be read, a crash by a request, a secret that is shown.

Not here: the settings of your own app or server, and a weak point in another project
that does not reach Vector2API.

## How a release is protected

- GitHub Actions builds it from a commit of this repository, and a person allows the upload.
- PyPI takes it only from this repository, without a stored password (Trusted Publishing).
- On PyPI only `vector2api` is ours. The modules are files of the release on GitHub, and
  `vector2api` holds the SHA-256 of each one: a changed file is refused.
- The Windows files are not signed yet: [CODE_SIGNING.md](CODE_SIGNING.md).
