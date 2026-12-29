# Code signing

This page says how the Windows files of Vector2API are made and who may sign them.
**No release is signed yet**, so Windows may warn about a file or, with Smart App Control
switched on, block it. [docs/windows.md](docs/windows.md) says what you can do.

## How a release is made

1. GitHub Actions builds a release from a commit of this repository, never the computer
   of a person.
2. A person with the role of approver looks at the commit and allows the signing of this
   one release, as soon as there is a certificate.

What will be signed are the programs and libraries (`.exe`, `.pyd`, `.dll`) in the Windows
packages of Vector2API. Files of other projects are not signed by us.

## Roles

| Role | Who |
| --- | --- |
| Authors, reviewers | [kishore-bot](https://github.com/kishore-bot) |
| Approvers | [kishore-bot](https://github.com/kishore-bot) |

Everyone with a role signs in to GitHub with a second factor.

## Privacy

See [PRIVACY.md](PRIVACY.md).

## Report a problem

A file that does harm, or that says it is ours and is not: open an
[issue](https://github.com/kishore-bot/Vector2Api/issues).
