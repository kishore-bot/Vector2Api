//! Between the network thread and the asyncio thread: requests one way,
//! answers the other. The network thread never waits for Python.

pub(crate) mod cookie_session;
pub(crate) mod answers;
pub(crate) mod cells;
pub(crate) mod encode;
pub(crate) mod promise;
pub(crate) mod forms;
pub(crate) mod inbox;
pub(crate) mod kinds;
pub(crate) mod invoke;
pub(crate) mod made;
pub(crate) mod pipe;
pub(crate) mod pools;
pub(crate) mod session;
pub(crate) mod shape;
pub(crate) mod typed;
pub(crate) mod wake;
pub(crate) mod work_queue;
