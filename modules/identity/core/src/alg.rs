//! The signature algorithms that are allowed. There is no other one.

use aws_lc_rs::signature::{self, RsaParameters};

/// One allowed algorithm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alg {
    Rs256,
    Rs384,
    Rs512,
    Ps256,
    Ps384,
    Ps512,
    Es256,
    Es384,
    EdDsa,
}

const ALL: [(Alg, &str); 9] = [
    (Alg::Rs256, "RS256"),
    (Alg::Rs384, "RS384"),
    (Alg::Rs512, "RS512"),
    (Alg::Ps256, "PS256"),
    (Alg::Ps384, "PS384"),
    (Alg::Ps512, "PS512"),
    (Alg::Es256, "ES256"),
    (Alg::Es384, "ES384"),
    (Alg::EdDsa, "EdDSA"),
];

impl Alg {
    /// The algorithm of this exact name. `none`, `HS256` and all else give `None`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        ALL.iter().find(|(_, known)| *known == name).map(|(alg, _)| *alg)
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        ALL.iter().find(|(alg, _)| *alg == self).map_or("", |(_, name)| *name)
    }

    pub(crate) fn rsa(self) -> Option<&'static RsaParameters> {
        Some(match self {
            Self::Rs256 => &signature::RSA_PKCS1_2048_8192_SHA256,
            Self::Rs384 => &signature::RSA_PKCS1_2048_8192_SHA384,
            Self::Rs512 => &signature::RSA_PKCS1_2048_8192_SHA512,
            Self::Ps256 => &signature::RSA_PSS_2048_8192_SHA256,
            Self::Ps384 => &signature::RSA_PSS_2048_8192_SHA384,
            Self::Ps512 => &signature::RSA_PSS_2048_8192_SHA512,
            Self::Es256 | Self::Es384 | Self::EdDsa => return None,
        })
    }
}

/// A set of allowed algorithms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Algs(u16);

impl Algs {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self((1 << 9) - 1);

    #[must_use]
    pub const fn with(self, alg: Alg) -> Self {
        Self(self.0 | 1 << alg as u16)
    }

    #[must_use]
    pub const fn has(self, alg: Alg) -> bool {
        self.0 & 1 << alg as u16 != 0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}
