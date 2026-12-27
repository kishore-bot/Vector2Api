//! The templates of `vector2 dev`: processes that have imported something and
//! started nothing, so a version is a fork of one. No file is ever imported
//! again in a process that has seen it.
//!
//! The first one has the libraries of the app, and no file of the app. The
//! second is a fork of it that has also imported the files of the app that the
//! last edit does not touch.
//!
//! A version gets the signal of its template's death, so a template is never
//! killed while it may have children: closing its link lets it wait for them
//! and end by itself.

pub use system::Templates;
#[cfg(target_os = "linux")]
pub use job::PARENT_VARIABLE;

/// A version from a template, and the number of files of the app it had before
/// it started.
pub struct Given {
    pub version: crate::version::Version,
    pub held: usize,
}

#[cfg(target_os = "linux")]
mod job;
#[cfg(target_os = "linux")]
mod system;

#[cfg(not(target_os = "linux"))]
mod system {
    use std::sync::Arc;

    use super::Given;
    use crate::dev::Plan;
    use crate::report::Record;
    use crate::watch::Change;

    /// Nothing can fork here: every version is a fresh process.
    #[derive(Default)]
    pub struct Templates;

    impl Templates {
        pub fn changed(&mut self, _: &[Change]) {}

        pub async fn version(&mut self, _: &[Change]) -> Result<Given, String> {
            Err("this system starts a fresh process for each change".into())
        }

        pub async fn advance(&mut self, _: &Arc<Plan>, _: &Record, _: &[String]) {
            std::future::pending::<()>().await;
        }
    }
}
