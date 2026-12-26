//! Who may use an upload or a stream: the asker that made it, or a read link.
//! Every other number is one a client could guess, so it is never enough alone.

use v2_sdk::Error;

use crate::asker::Asker;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Made by a request. Only a call with the same handle, tenant and user may use it.
    Asker { handle: i64, folder: String, user: String },
    /// Made by a read link. The number is random and the link is the secret, so
    /// any caller that holds the number may read on.
    Link,
}

impl Owner {
    /// The owner of a new upload or stream made by `who`.
    pub fn of(who: &Option<Asker>) -> Result<Self, Error> {
        let asker = Asker::tenant(who)?;
        Ok(Self::Asker { handle: asker.handle, folder: asker.folder(), user: asker.user.clone() })
    }

    /// Whether a call by `who` may use something this owner made.
    pub fn admits(&self, who: &Option<Asker>) -> bool {
        match self {
            Self::Link => true,
            Self::Asker { handle, folder, user } => match who {
                Some(asker) => asker.handle == *handle && asker.folder() == *folder && asker.user == *user,
                None => false,
            },
        }
    }

    /// The tenant folder that the owner counts against, when there is one.
    pub fn folder(&self) -> Option<&str> {
        match self {
            Self::Asker { folder, .. } => Some(folder),
            Self::Link => None,
        }
    }
}
