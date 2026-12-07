//! Wire types and pure JSONL framing logic shared by the IPC server and its
//! clients.  No socket code lives here.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::fsm::{GestureEvent, ModeOverride};

pub const PROTOCOL_VERSION: u8 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EventMessage {
    pub v: u8,
    pub seq: u64,
    pub ts_ms: u64,
    pub event: String,
    pub mode: String,
    pub state: String,
    pub theta_deg: f64,
    pub dtheta_deg: f64,
    pub omega_deg_s: f64,
    pub detent: i32,
    pub r_mm: f64,
    pub quadrant: String,
    pub mods: Vec<String>,
    pub fingers: u8,
}

impl EventMessage {
    pub fn from_gesture(seq: u64, event: &GestureEvent) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            seq,
            ts_ms: event.ts_ms,
            event: event.event.as_str().to_string(),
            mode: event.mode.as_str().to_string(),
            state: event.state.name().to_string(),
            theta_deg: event.theta_deg,
            dtheta_deg: event.dtheta_deg,
            omega_deg_s: event.omega_deg_s,
            detent: event.detent,
            r_mm: event.r_mm,
            quadrant: event.quadrant.as_str().to_string(),
            mods: event.mods.active_names(),
            fingers: event.fingers,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    SetMode {
        mode: ModeOverride,
    },
    SetConfig {
        #[serde(default)]
        sensitivity: Option<i32>,
        #[serde(default)]
        detent_deg: Option<f64>,
        #[serde(default)]
        reverse_vertical: Option<bool>,
    },
    // Struct variants rather than unit variants: serde's internally tagged
    // unit-variant visitor ignores every non-tag field, so `deny_unknown_fields`
    // can only take effect for struct variants.
    Status {},
    Ping {},
}

impl Command {
    pub fn parse(line: &str) -> Result<Self, String> {
        serde_json::from_str(line).map_err(|error| error.to_string())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CommandResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

impl CommandResponse {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            data: Map::new(),
        }
    }

    pub fn with_data(data: Map<String, Value>) -> Self {
        Self {
            ok: true,
            error: None,
            data,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            data: Map::new(),
        }
    }
}

pub fn encode_jsonl<T: Serialize>(value: &T) -> Result<String, String> {
    let mut encoded = serde_json::to_string(value).map_err(|error| error.to_string())?;
    encoded.push('\n');
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_has_required_fields() {
        let event = EventMessage {
            v: 1,
            seq: 7,
            ts_ms: 42,
            event: "gesture_update".into(),
            mode: "dial".into(),
            state: "dialing".into(),
            theta_deg: 90.0,
            dtheta_deg: 15.0,
            omega_deg_s: 300.0,
            detent: 1,
            r_mm: 11.0,
            quadrant: "S".into(),
            mods: vec!["super".into(), "alt".into()],
            fingers: 1,
        };
        let json = encode_jsonl(&event).unwrap();
        let value: Value = serde_json::from_str(json.trim()).unwrap();
        for key in [
            "v",
            "seq",
            "ts_ms",
            "event",
            "mode",
            "state",
            "theta_deg",
            "dtheta_deg",
            "omega_deg_s",
            "detent",
            "r_mm",
            "quadrant",
            "mods",
            "fingers",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
    }

    #[test]
    fn parses_all_commands() {
        assert_eq!(
            Command::parse(r#"{"cmd":"set_mode","mode":"dial"}"#).unwrap(),
            Command::SetMode {
                mode: ModeOverride::Dial
            }
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"ping"}"#).unwrap(),
            Command::Ping {}
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"status"}"#).unwrap(),
            Command::Status {}
        );
        assert!(Command::parse(r#"{"cmd":"status","extra":1}"#).is_err());
        assert!(Command::parse(r#"{"cmd":"ping","extra":1}"#).is_err());
    }
}
