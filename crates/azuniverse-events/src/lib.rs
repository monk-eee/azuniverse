//! Service-independent Event Grid and CloudEvents envelopes and outbound delivery.

#![forbid(unsafe_code)]

mod dead_letter;
mod publisher;

pub use dead_letter::{DeadLetterError, DeadLetterStore, MAX_DEAD_LETTERS};
pub use publisher::{DeliveryFailure, EventPublisher, HttpPublisher, PublishError, PublishOptions};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventGridEvent {
    pub id: String,
    pub event_type: String,
    pub subject: String,
    pub event_time: String,
    pub data_version: String,
    pub metadata_version: String,
    pub data: Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudEventsVersion {
    #[serde(rename = "1.0")]
    V1,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudEvent {
    #[serde(rename = "specversion")]
    pub spec_version: CloudEventsVersion,
    pub id: String,
    pub source: String,
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(rename = "datacontenttype", skip_serializing_if = "Option::is_none")]
    pub data_content_type: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_data",
        skip_serializing_if = "Option::is_none"
    )]
    pub data: Option<Value>,
}

fn present_data<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

/// One structured event per publish call. Event Grid uses a single-element HTTP array.
#[derive(Clone, PartialEq)]
pub enum Event {
    EventGrid(EventGridEvent),
    CloudEvents(CloudEvent),
}

impl Event {
    fn schema(&self) -> dead_letter::Schema {
        match self {
            Self::EventGrid(_) => dead_letter::Schema::EventGrid,
            Self::CloudEvents(_) => dead_letter::Schema::CloudEvents,
        }
    }
}
