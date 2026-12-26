//! Free resets are optional grants, independent of the ordinary usage windows.
//! Persist only the count, kind, state and end. Never retain a redemption ID.
use serde::{Deserialize, Serialize};

const MAX_CREDITS: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub available_count: u64,
    pub credits: Vec<Credit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    pub reset_type: Kind,
    pub status: Status,
    /// Unix seconds on the wire, in storage and in MCP.
    pub expires_at: Option<i64>,
    // Older snapshots collapsed missing and null. Never infer permanence
    // from those records without a new, explicit null on the wire.
    #[serde(default)]
    pub does_not_expire: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    CodexRateLimits,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Available,
    Redeeming,
    Redeemed,
    #[serde(other)]
    Unknown,
}

impl Summary {
    /// A bad optional field must never discard an otherwise good quota answer.
    pub fn from_wire(value: &serde_json::Value) -> Option<Self> {
        let available_count = value.get("availableCount")?.as_u64()?;
        let credits = value
            .get("credits")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .take(MAX_CREDITS)
            .map(|item| Credit {
                reset_type: serde_json::from_value(item["resetType"].clone())
                    .unwrap_or(Kind::Unknown),
                status: serde_json::from_value(item["status"].clone()).unwrap_or(Status::Unknown),
                expires_at: item["expiresAt"]
                    .as_i64()
                    .filter(|v| (1..=253_402_300_799).contains(v)),
                does_not_expire: item
                    .get("expiresAt")
                    .is_some_and(serde_json::Value::is_null),
            })
            .collect();
        Some(Self {
            available_count,
            credits,
        })
    }
}

/// A damaged optional entry cannot invalidate the enclosing account.
pub(crate) fn stored_summary<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Summary>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let Ok(mut summary) = serde_json::from_value::<Summary>(value) else {
        return Ok(None);
    };
    summary.credits.truncate(MAX_CREDITS);
    for credit in &mut summary.credits {
        if let Some(end) = credit.expires_at {
            if credit.does_not_expire || !(1..=253_402_300_799).contains(&end) {
                return Ok(None);
            }
        }
    }
    Ok(Some(summary))
}
