//! The events fournil records, in the CloudEvents envelope: what a producer hands the log,
//! and what a consumer reads back.

mod catalogue;

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};

pub use catalogue::*;

/// The CloudEvents version of the envelope.
pub const SPEC_VERSION: &str = "1.0";
const DATA_CONTENT_TYPE: &str = "application/json";

/// A UUIDv7 the log mints when it stores the event, and the key consumers deduplicate on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EventId(pub uuid::Uuid);

impl EventId {
    #[must_use]
    pub fn generate() -> Self {
        Self(uuid::Uuid::now_v7())
    }
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The component that emits an event: its CloudEvents `source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Puller,
    Scheduler,
    Publisher,
    Broker,
}

impl Source {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Puller => "/fournil/puller",
            Self::Scheduler => "/fournil/scheduler",
            Self::Publisher => "/fournil/publisher",
            Self::Broker => "/fournil/broker",
        }
    }
}

/// The chain an event belongs to. `correlation_id` is the id of what started it, copied onto
/// every event published in reaction; `causation_id` the id of what directly caused this one;
/// `traceparent` the W3C trace context when the event was created, copied as is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    pub correlation_id: String,
    pub causation_id: String,
    pub traceparent: Option<String>,
}

impl Cause {
    /// A new chain, started by something that is not an event, such as a pass of the puller.
    #[must_use]
    pub fn start() -> Self {
        let id = uuid::Uuid::now_v7().to_string();
        Self {
            correlation_id: id.clone(),
            causation_id: id,
            traceparent: None,
        }
    }
}

/// An event as a producer hands it to the log, which gives it its id.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub source: Source,
    /// When it happened, set by the producer.
    pub time: jiff::Timestamp,
    pub cause: Cause,
    pub kind: EventKind,
}

impl NewEvent {
    #[must_use]
    pub fn new(
        source: Source,
        time: jiff::Timestamp,
        cause: &Cause,
        kind: impl Into<EventKind>,
    ) -> Self {
        Self {
            source,
            time,
            cause: cause.clone(),
            kind: kind.into(),
        }
    }

    /// The event as the log stores it, under the id the log minted.
    #[must_use]
    pub fn stored(&self, id: EventId) -> Event {
        Event {
            id,
            source: self.source.as_str().to_owned(),
            subject: self.kind.subject(),
            time: self.time,
            cause: self.cause.clone(),
            payload: Payload::Known(self.kind.clone()),
        }
    }
}

/// A stored event, serialised as one CloudEvents document in structured JSON mode.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: EventId,
    pub source: String,
    pub subject: String,
    pub time: jiff::Timestamp,
    pub cause: Cause,
    pub payload: Payload,
}

/// What an event carries: a type this version of fournil knows, or one a newer version added,
/// which a consumer skips.
#[derive(Debug, Clone, PartialEq)]
// Nearly every payload is `Known`, the large one: boxing it would allocate once per event to
// shrink only the rare `Unknown`.
#[allow(clippy::large_enum_variant)]
pub enum Payload {
    Known(EventKind),
    Unknown {
        type_name: String,
        data: serde_json::Value,
    },
}

impl Event {
    #[must_use]
    pub fn type_name(&self) -> &str {
        match &self.payload {
            Payload::Known(kind) => kind.type_name(),
            Payload::Unknown { type_name, .. } => type_name,
        }
    }

    /// The CloudEvents `data`, as it is written, whatever its type.
    ///
    /// # Errors
    ///
    /// A known payload that does not serialise, which its types never produce.
    pub fn data(&self) -> serde_json::Result<serde_json::Value> {
        match &self.payload {
            Payload::Known(kind) => kind.encode(),
            Payload::Unknown { data, .. } => Ok(data.clone()),
        }
    }
}

/// The CloudEvents attributes, as they are written. Unknown attributes are ignored, so an
/// extension added later reads with an older fournil.
#[derive(Serialize, Deserialize)]
struct Envelope {
    specversion: String,
    id: EventId,
    source: String,
    #[serde(rename = "type")]
    type_name: String,
    subject: String,
    time: jiff::Timestamp,
    correlationid: String,
    causationid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    traceparent: Option<String>,
    datacontenttype: Option<String>,
    data: serde_json::Value,
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let data = self.data().map_err(ser::Error::custom)?;
        Envelope {
            specversion: SPEC_VERSION.to_owned(),
            id: self.id,
            source: self.source.clone(),
            type_name: self.type_name().to_owned(),
            subject: self.subject.clone(),
            time: self.time,
            correlationid: self.cause.correlation_id.clone(),
            causationid: self.cause.causation_id.clone(),
            traceparent: self.cause.traceparent.clone(),
            datacontenttype: Some(DATA_CONTENT_TYPE.to_owned()),
            data,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Event {
    /// A type fournil does not know reads as [`Payload::Unknown`]; the data of a type it knows
    /// that does not match that type is an error.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let envelope = Envelope::deserialize(deserializer)?;
        let payload = match EventKind::decode(&envelope.type_name, envelope.data.clone()) {
            Some(kind) => Payload::Known(kind.map_err(de::Error::custom)?),
            None => Payload::Unknown {
                type_name: envelope.type_name,
                data: envelope.data,
            },
        };
        Ok(Self {
            id: envelope.id,
            source: envelope.source,
            subject: envelope.subject,
            time: envelope.time,
            cause: Cause {
                correlation_id: envelope.correlationid,
                causation_id: envelope.causationid,
                traceparent: envelope.traceparent,
            },
            payload,
        })
    }
}

#[cfg(test)]
mod tests;
