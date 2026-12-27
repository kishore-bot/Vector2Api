//! The small contract of a provider of text messages or push messages. Another
//! provider is one more file here and one line in `open`.

mod firebase;
mod google;
mod http;
mod twilio;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use v2_sdk::Error;

use crate::gateways::Gateways;

pub(crate) use firebase::Firebase;
pub(crate) use twilio::Twilio;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Sms,
    Push,
}

impl Way {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Push => "push",
        }
    }
}

/// One message to one receiver. A text message has no title.
pub(crate) struct Message<'a> {
    pub(crate) to: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
}

/// What became of one try.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The provider said yes.
    Sent,
    /// The provider surely did not take it: try again.
    Later,
    /// This number or device never works again. The word is ours, never the
    /// text of the provider.
    Refused(&'static str),
    /// The provider may have taken it: never send it again.
    Unknown,
    /// Refused for another reason, such as a wrong setting: not tried again.
    Failed,
}

pub(crate) type Sending<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

pub(crate) trait Provider: Send + Sync {
    fn send<'a>(&'a self, message: Message<'a>) -> Sending<'a>;
}

/// The providers that the settings name. `None` for a way that is not set up.
#[derive(Clone, Default)]
pub(crate) struct Providers {
    pub(crate) sms: Option<Arc<dyn Provider>>,
    pub(crate) push: Option<Arc<dyn Provider>>,
}

impl Providers {
    /// Reads the certificates and the key only for a way that is set up.
    pub(crate) fn open(gateways: &Gateways) -> Result<Self, Error> {
        let mut made = Self::default();
        if let Some(sms) = gateways.twilio()? {
            made.sms = Some(Arc::new(Twilio::new(sms)?));
        }
        if let Some(push) = gateways.firebase()? {
            made.push = Some(Arc::new(Firebase::new(push)?));
        }
        Ok(made)
    }

    pub(crate) fn of(&self, way: Way) -> Option<&Arc<dyn Provider>> {
        match way {
            Way::Sms => self.sms.as_ref(),
            Way::Push => self.push.as_ref(),
        }
    }
}
