//! One connection in use. The library's loop runs in its own task, so keep-alive
//! and acknowledgements go on while the database works.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rumqttc::{
    AsyncClient, Event, EventLoop, Incoming, Publish, PublishNoticeError, PublishOptions, PublishProperties, QoS,
    RetainForwardRule, SubscribeFilter, SubscribeReasonCode,
};
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use v2_brokers::{Config, Fault, Link, Outgoing, Received, headers};

use crate::identity;

/// Room for the fixed parts of a PUBLISH and the lengths of its properties.
const PACKET_ROOM: usize = 128;
const LOST: Fault = Fault::Down("the connection to the broker is lost");
/// The longest one `receive` waits.
const WAIT: Duration = Duration::from_secs(1);
const SUBSCRIBE: Duration = Duration::from_secs(10);
const LAST_ACKS: Duration = Duration::from_millis(300);

const REFUSED: Fault =
    Fault::Down("the broker refused a subscription. It needs shared subscriptions and the right to read");
const NO_ANSWER: Fault = Fault::Down("the broker did not answer the subscription");

/// The user property with this name; the first one counts.
pub(crate) fn property<'a>(publish: &'a Publish, name: &str) -> Option<&'a str> {
    let properties = publish.properties.as_ref()?;
    properties.user_properties.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

/// The token is the message itself, so it can be given again.
pub(crate) fn received(publish: Publish) -> Received<Publish> {
    let header = |name| property(&publish, name).map(str::to_owned);
    Received {
        // A topic that is not UTF-8 matches no filter.
        source: std::str::from_utf8(&publish.topic).unwrap_or_default().to_owned(),
        body: publish.payload.to_vec(),
        tenant: header(headers::TENANT),
        key: header(headers::KEY),
        signature: header(headers::SIGNATURE),
        token: publish,
    }
}

pub struct MqttLink {
    client: AsyncClient,
    incoming: tokio::sync::Mutex<mpsc::Receiver<Publish>>,
    /// Not stored and not acknowledged: given out first.
    again: Mutex<VecDeque<Publish>>,
    down: watch::Receiver<bool>,
    events: JoinHandle<()>,
    group: String,
    receive: Vec<String>,
    /// The largest packet that the broker takes, if it says one.
    largest: Option<u32>,
}

/// Ends at the first fault: the core makes a new connection.
/// `kept` places stay free for messages with an acknowledgement, of which the
/// broker sends at most so many.
async fn drive(mut events: EventLoop, found: mpsc::Sender<Publish>, kept: usize, down: watch::Sender<bool>) {
    loop {
        match events.poll().await {
            // QoS 0 has no acknowledgement and no limit of the broker.
            Ok(Event::Incoming(Incoming::Publish(publish)))
                if publish.qos == QoS::AtMostOnce && found.capacity() <= kept => {}
            Ok(Event::Incoming(Incoming::Publish(publish))) => {
                if found.try_send(publish).is_err() {
                    break;
                }
            }
            Ok(Event::Incoming(Incoming::Disconnect(_))) | Err(_) => break,
            Ok(_) => {}
        }
    }
    down.send_replace(true);
}

impl MqttLink {
    pub(crate) fn new(client: AsyncClient, events: EventLoop, largest: Option<u32>, config: &Config) -> Self {
        let (found, incoming) = mpsc::channel(config.max_open * 2 + 16);
        let (down, watched) = watch::channel(false);
        Self {
            client,
            incoming: tokio::sync::Mutex::new(incoming),
            again: Mutex::default(),
            down: watched,
            events: tokio::spawn(drive(events, found, config.max_open, down)),
            group: config.reader("group"),
            receive: config.receive.clone(),
            largest,
        }
    }

    fn connected(&self) -> Result<(), Fault> {
        if *self.down.borrow() { Err(LOST) } else { Ok(()) }
    }

    /// The broker's session keeps the subscriptions of an earlier version of the
    /// app, which would deliver a second copy or take messages that nothing here
    /// handles. Removes them; the list of what may be there is written first.
    async fn drop_others(&self, wanted: &[String]) -> Result<(), Fault> {
        const NOT_REMOVED: Fault = Fault::Down("the broker did not remove an old subscription");
        let mut all = identity::subscribed();
        let old: Vec<String> = all.iter().filter(|filter| !wanted.contains(filter)).cloned().collect();
        all.extend(wanted.iter().filter(|filter| !all.contains(filter)).cloned().collect::<Vec<_>>());
        const NOT_KEPT: Fault = Fault::Down("the list of subscriptions in .vector/mqtt cannot be written");
        if !identity::remember(&all) {
            return Err(NOT_KEPT);
        }
        for filter in &old {
            let answer = timeout(SUBSCRIBE, async {
                let notice = self.client.unsubscribe_tracked(filter.as_str()).await.map_err(|_| LOST)?;
                notice.wait_async().await.map_err(|_| NOT_REMOVED)
            });
            let answer = answer.await.map_err(|_| NO_ANSWER)??;
            // Success, or there was none.
            if !answer.reasons.iter().all(|reason| (*reason as u8) < 0x80) {
                return Err(NOT_REMOVED);
            }
        }
        if identity::remember(wanted) { Ok(()) } else { Err(NOT_KEPT) }
    }
}

impl Drop for MqttLink {
    fn drop(&mut self) {
        self.events.abort();
    }
}

impl Link for MqttLink {
    type Token = Publish;

    async fn send(&self, message: &Outgoing<'_>) -> Result<(), Fault> {
        self.connected()?;
        if message.destination.contains(['+', '#']) {
            return Err(Fault::Invalid("a topic cannot hold + or #"));
        }
        let mut properties = PublishProperties {
            content_type: Some(message.content_type.to_owned()),
            ..PublishProperties::default()
        };
        let named = message.headers().into_iter().map(|(name, value)| (name.to_owned(), value.to_owned()));
        properties.user_properties.extend(named);
        let extra: usize = properties.user_properties.iter().map(|(name, value)| name.len() + value.len() + 5).sum();
        let size = message.body.len() + message.destination.len() + message.content_type.len() + extra + PACKET_ROOM;
        // Sent anyway, the broker would end the connection, again and again.
        if self.largest.is_some_and(|most| size > most as usize) {
            return Err(Fault::Invalid("the event is larger than the packets of the broker"));
        }
        let options = PublishOptions::at_least_once().properties(properties);
        let notice = self.client.publish_tracked(message.destination, message.body.to_vec(), options).await;
        match notice.map_err(|_| LOST)?.wait_completion_async().await {
            Ok(()) => Ok(()),
            Err(PublishNoticeError::V5PubAck(_)) => {
                Err(Fault::Refused("the broker refused the message. May this login publish to the topic?"))
            }
            Err(_) => Err(LOST),
        }
    }

    async fn listen(&self, more: &[String]) -> Result<(), Fault> {
        // Shared: each message goes to one process of the group.
        let wanted: Vec<String> =
            self.receive.iter().chain(more).map(|filter| format!("$share/{}/{filter}", self.group)).collect();
        self.drop_others(&wanted).await?;
        if wanted.is_empty() {
            return Ok(());
        }
        let filters: Vec<SubscribeFilter> = wanted
            .iter()
            .map(|path| SubscribeFilter {
                path: path.clone(),
                qos: QoS::AtLeastOnce,
                nolocal: false,
                preserve_retain: false,
                // A retained message would run its method again at each connection.
                retain_forward_rule: RetainForwardRule::Never,
            })
            .collect();
        let answer = timeout(SUBSCRIBE, async {
            let notice = self.client.subscribe_many_tracked(filters).await.map_err(|_| LOST)?;
            notice.wait_async().await.map_err(|_| REFUSED)
        });
        let answer = answer.await.map_err(|_| NO_ANSWER)??;
        let granted = |code: &SubscribeReasonCode| {
            matches!(code, SubscribeReasonCode::Success(QoS::AtLeastOnce | QoS::ExactlyOnce))
        };
        if answer.return_codes.len() == wanted.len() && answer.return_codes.iter().all(granted) {
            Ok(())
        } else {
            Err(REFUSED)
        }
    }

    async fn receive(&self, most: usize) -> Result<Vec<Received<Publish>>, Fault> {
        self.connected()?;
        {
            let mut again = self.again.lock().unwrap_or_else(PoisonError::into_inner);
            if !again.is_empty() {
                let many = most.min(again.len());
                return Ok(again.drain(..many).map(received).collect());
            }
        }
        let mut incoming = self.incoming.lock().await;
        // Cancelling this wait loses nothing, and nothing is awaited after it.
        let first = match timeout(WAIT, incoming.recv()).await {
            Err(_) => return Ok(Vec::new()),
            Ok(None) => return Err(LOST),
            Ok(Some(publish)) => publish,
        };
        let mut found = vec![received(first)];
        while found.len() < most {
            let Ok(publish) = incoming.try_recv() else { break };
            found.push(received(publish));
        }
        Ok(found)
    }

    async fn ack(&self, token: Publish, _poison: bool) -> Result<(), Fault> {
        // Nothing to do for QoS 0. A poison message is acknowledged: it was logged,
        // and the broker would only send it again.
        self.client.ack(&token).await.map_err(|_| LOST)
    }

    async fn later(&self, tokens: Vec<Publish>) -> Result<(), Fault> {
        // MQTT has no way to say "not now", so they stay here, unacknowledged. If
        // the process ends, the broker still has them.
        let mut again = self.again.lock().unwrap_or_else(PoisonError::into_inner);
        for publish in tokens.into_iter().rev() {
            again.push_front(publish);
        }
        Ok(())
    }

    async fn close(mut self) {
        // The acknowledgements in the queue go out before the goodbye, which keeps
        // the session.
        if self.client.disconnect().await.is_ok() {
            let _ = timeout(LAST_ACKS, &mut self.events).await;
        }
    }
}
