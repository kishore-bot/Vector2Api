//! The Pythons that the engine has a wheel for. A new version is added here, in
//! `pyproject.toml`, `tools/pack/src/metadata.rs`, `bench/release/build.sh` and the
//! workflows; `tests/python/test_pythons.py` compares them.

/// Major and minor.
pub type Version = (u8, u8);

/// Each with the image of its container, looked up on 2026-12-31. The version and the
/// digest are changed together.
const ALL: [(Version, &str); 3] = [
    ((3, 13), "3.13.18-slim-trixie@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f"),
    ((3, 14), "3.14.11-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0"),
    ((3, 15), "3.15.3-slim-trixie@sha256:0f67aa500f18586fe4e9bb124c4431661e28e5254fddab76027fc8b8fc751b8a"),
];

pub(crate) const NEWEST: Version = (3, 15);

pub(crate) fn is_known(version: Version) -> bool {
    ALL.iter().any(|(one, _)| *one == version)
}

/// `3.13, 3.14 and 3.15`
pub(crate) fn named() -> String {
    let names: Vec<String> = ALL.iter().map(|((major, minor), _)| format!("{major}.{minor}")).collect();
    let (last, first) = names.split_last().expect("some");
    format!("{} and {last}", first.join(", "))
}

/// The tag of `docker.io/library/python` with its digest.
pub(crate) fn image(version: Version) -> &'static str {
    let found = ALL.iter().find(|(one, _)| *one == version);
    found.unwrap_or(&ALL[ALL.len() - 1]).1
}
