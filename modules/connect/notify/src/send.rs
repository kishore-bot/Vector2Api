//! What one `send` does. The store is a trait, so that the tests need none.

use v2_sdk::Error;

use crate::errors::invalid;
use crate::provider::Way;
use crate::receivers;
use crate::ways::Ways;

pub(crate) struct Notice<'a> {
    pub(crate) id: &'a str,
    pub(crate) user: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) title: &'a str,
    pub(crate) text: &'a str,
    pub(crate) address: Option<&'a str>,
    /// Two sends with the same key are one.
    pub(crate) key: &'a str,
    pub(crate) phone: Option<&'a str>,
    /// Each token once.
    pub(crate) devices: Option<&'a [String]>,
}

/// The most in one hour.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Notifications of one user.
    pub(crate) per_hour: i64,
    /// Text messages of one tenant.
    pub(crate) sms_per_hour: i64,
    /// Push messages of one tenant, one for each device.
    pub(crate) push_per_hour: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    New(String),
    /// Sent before with this key; nothing was done.
    Again(String),
    /// The user or the tenant has the most for this hour; nothing was done.
    Limited,
}

/// All of it in one transaction.
pub(crate) trait Ledger {
    async fn found(&self, user: &str, key: &str) -> Result<Option<String>, Error>;
    async fn in_last_hour(&self, user: &str) -> Result<i64, Error>;
    async fn choice(&self, user: &str, kind: &str) -> Result<Option<Ways>, Error>;
    /// Messages of one way that the tenant queued in the last hour.
    async fn queued_in_last_hour(&self, way: Way) -> Result<i64, Error>;
    /// False: another send with this key was first.
    async fn keep(&self, notice: &Notice<'_>, shown: bool) -> Result<bool, Error>;
    async fn mail(&self, notice: &Notice<'_>, address: &str) -> Result<(), Error>;
    async fn webhook(&self, notice: &Notice<'_>) -> Result<(), Error>;
    /// A text message or a push to one receiver, to send after the commit.
    async fn queue(&self, notice: &Notice<'_>, way: Way, receiver: &str) -> Result<(), Error>;
}

/// Who gets an SMS and a push, checked before anything is stored.
fn phones<'a>(notice: &Notice<'a>, ways: Ways) -> Result<(Option<&'a str>, &'a [String]), Error> {
    let number = match (ways.sms, notice.phone) {
        (true, None) => return Err(invalid("this user gets SMS for this kind; pass phone=...")),
        (true, number) => {
            receivers::sms_length(notice.text)?;
            number
        }
        (false, _) => None,
    };
    let devices = match (ways.push, notice.devices) {
        (true, None) => return Err(invalid("this user gets push for this kind; pass devices=[...]")),
        (true, Some(devices)) => {
            receivers::push_length(notice.title, notice.text)?;
            devices
        }
        (false, _) => &[],
    };
    Ok((number, devices))
}

pub(crate) async fn send(
    ledger: &impl Ledger,
    notice: &Notice<'_>,
    default: Ways,
    limits: Limits,
) -> Result<Sent, Error> {
    if let Some(id) = ledger.found(notice.user, notice.key).await? {
        return Ok(Sent::Again(id));
    }
    // Sends at the same moment may pass a limit by a few.
    if ledger.in_last_hour(notice.user).await? >= limits.per_hour {
        return Ok(Sent::Limited);
    }
    let ways = ledger.choice(notice.user, notice.kind).await?.unwrap_or(default);
    // A mail without an address is a mistake of the app: nothing is stored.
    let address = match (ways.mail, notice.address) {
        (true, None) => return Err(invalid("this user gets mail for this kind; pass address=...")),
        (true, address) => address,
        (false, _) => None,
    };
    let (number, devices) = phones(notice, ways)?;
    let wanted = [
        (Way::Sms, i64::from(number.is_some()), limits.sms_per_hour),
        (Way::Push, devices.len() as i64, limits.push_per_hour),
    ];
    for (way, more, most) in wanted {
        if more > 0 && ledger.queued_in_last_hour(way).await? + more > most {
            return Ok(Sent::Limited);
        }
    }
    if !ledger.keep(notice, ways.site).await? {
        let id = ledger.found(notice.user, notice.key).await?;
        return Ok(Sent::Again(id.unwrap_or_default()));
    }
    if let Some(address) = address {
        ledger.mail(notice, address).await?;
    }
    if ways.webhook {
        ledger.webhook(notice).await?;
    }
    if let Some(number) = number {
        ledger.queue(notice, Way::Sms, number).await?;
    }
    for device in devices {
        ledger.queue(notice, Way::Push, device).await?;
    }
    Ok(Sent::New(notice.id.to_owned()))
}
