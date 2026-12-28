# Code signing policy

This page says who signs the Windows files of Vector2API and how. **No release is
signed yet.** We are applying to the SignPath Foundation, which signs open source
projects without charge. Once the project is accepted, this holds:

> Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

## What is signed

The programs and libraries (`.exe`, `.pyd`, `.dll`) in the Windows packages of
Vector2API, built from this repository. Files of other projects are not signed by us.

## How

1. A release is built by GitHub Actions from a commit of this repository, never on the
   computer of a person.
2. A person with the role of approver looks at the commit and allows the signing of
   this one release.
3. SignPath signs the files. The key never leaves SignPath.

## Roles

| Role | Who |
| --- | --- |
| Authors, reviewers | [kishore-bot](https://github.com/kishore-bot) |
| Approvers | [kishore-bot](https://github.com/kishore-bot) |

Everyone with a role signs in to GitHub and SignPath with a second factor.

## Privacy

See [PRIVACY.md](PRIVACY.md).

## Report a problem

A signed file that should not be, or that does harm: open an
[issue](https://github.com/kishore-bot/Vector2Api/issues).
