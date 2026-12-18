//! Optional, user-initiated summaries. Only this fixed numeric schema can leave the app.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    seconds: u32,
    metres: u32,
    average_w: u32,
    peak_w: u32,
    work_kj: u32,
    average_rpm: Option<u32>,
    power_zone_seconds: [u32; 7],
    estimated_zones: bool,
    best_w_5s_1m_5m_20m: [Option<u32>; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    average_bpm: Option<u32>,
}

#[cfg(target_os = "macos")]
mod vault {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "local.velocal-trainer.openai";
    const ACCOUNT: &str = "ride-review";
    pub fn save(key: Option<String>) -> Result<(), String> {
        if let Some(key) = key {
            let key = key.trim();
            if !key.starts_with("sk-")
                || key.len() > 512
                || !key.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err("Enter a valid OpenAI API key.".into());
            }
            set_generic_password(SERVICE, ACCOUNT, key.as_bytes())
                .map_err(|_| "Could not save the key in Keychain.".into())
        } else {
            match delete_generic_password(SERVICE, ACCOUNT) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(_) => Err("Could not remove the key from Keychain.".into()),
            }
        }
    }
    pub fn read() -> Result<String, String> {
        get_generic_password(SERVICE, ACCOUNT)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| "Save your OpenAI key or allow Keychain access first.".into())
    }
}

#[cfg(not(target_os = "macos"))]
mod vault {
    pub fn save(_: Option<String>) -> Result<(), String> {
        Err("Keychain requires macOS.".into())
    }
    pub fn read() -> Result<String, String> {
        Err("Keychain requires macOS.".into())
    }
}

#[tauri::command(async)]
pub fn review_key(key: Option<String>) -> Result<(), String> {
    vault::save(key)
}

fn request(metrics: Metrics) -> String {
    json!({
        "model":"gpt-4.1-mini","store":false,"max_output_tokens":400,
        "instructions":"Write a short plain-text review of this indoor ride. Use the measured values. Describe effort distribution and strongest sustained efforts. Explain gaps and estimates. Do not infer changes over time, fitness trends, health or training recommendations from one session.",
        "input":json!(metrics).to_string()
    }).to_string()
}

fn parse(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    if value["status"] != "completed" {
        return None;
    }
    value["output"]
        .as_array()?
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .find(|part| part["type"] == "output_text")?["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

#[tauri::command(async)]
pub fn review_ride(metrics: Metrics, confirmed: bool) -> Result<String, String> {
    if !confirmed {
        return Err("Confirm the metrics before sending.".into());
    }
    let key = vault::read()?;
    let client: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut response = client
        .post("https://api.openai.com/v1/responses")
        .header("Authorization", format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .send(request(metrics).as_bytes())
        .map_err(|error| match error {
            ureq::Error::StatusCode(401 | 403) => "Check the saved API key and model access.",
            ureq::Error::StatusCode(429) => "OpenAI rate limit or quota reached.",
            _ => "Review unavailable. Check your connection or try later.",
        })?;
    let body = response
        .body_mut()
        .with_config()
        .limit(65536)
        .read_to_vec()
        .map_err(|_| "Could not read the review.")?;
    parse(&body).ok_or_else(|| "OpenAI did not return a complete review.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_approved_metrics_are_sent() {
        let mut data = json!({"seconds":12,"metres":45,"average_w":100,"peak_w":150,"work_kj":1,"average_rpm":80,
            "power_zone_seconds":[12,0,0,0,0,0,0],"estimated_zones":false,"best_w_5s_1m_5m_20m":[100,null,null,null]});
        let body = request(serde_json::from_value(data.clone()).unwrap());
        assert!(!body.contains("bpm"));
        assert!(review_ride(serde_json::from_value(data.clone()).unwrap(), false).is_err());
        data["lat"] = json!(52);
        assert!(serde_json::from_value::<Metrics>(data).is_err());
        assert!(parse(b"{}").is_none());
        assert_eq!(parse(br#"{"status":"completed","output":[{"content":[{"type":"output_text","text":"Done"}]}]}"#).as_deref(),Some("Done"));
    }
}
