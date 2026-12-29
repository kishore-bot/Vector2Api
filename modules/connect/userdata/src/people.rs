//! The places that hold rows of a person: modules and marked methods of the app.
//! The walks use them through [`People`], so their tests need no database.

use v2_sdk::Error;
use v2_userdata_contract::{Ask, Part, Removed};

pub(crate) trait People {
    /// The name of each place, in the order of an erase.
    fn names(&self) -> Vec<String>;
    async fn export(&self, at: usize, ask: &Ask) -> Result<(Vec<Part>, Option<String>), Error>;
    async fn erase(&self, at: usize, ask: &Ask) -> Result<(Vec<Removed>, Option<String>), Error>;
}
