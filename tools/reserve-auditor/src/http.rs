//! Minimal HTTP abstraction so the audit logic can be tested without the network.

use serde_json::Value;

pub type Result<T> = std::result::Result<T, String>;

pub trait Transport {
    fn get_json(&self, url: &str) -> Result<Value>;
    fn get_text(&self, url: &str) -> Result<String>;
    fn post_json(&self, url: &str, body: &Value) -> Result<Value>;
}

/// Real transport over HTTPS (ureq, blocking, with a timeout).
pub struct Ureq {
    agent: ureq::Agent,
}

impl Ureq {
    pub fn new(timeout_secs: u64) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .user_agent("plsbtc-reserve-auditor/0.1")
            .build();
        Self { agent }
    }
}

impl Transport for Ureq {
    fn get_json(&self, url: &str) -> Result<Value> {
        self.agent
            .get(url)
            .call()
            .map_err(|e| format!("GET {url}: {e}"))?
            .into_json()
            .map_err(|e| format!("GET {url}: bad JSON: {e}"))
    }

    fn get_text(&self, url: &str) -> Result<String> {
        self.agent
            .get(url)
            .call()
            .map_err(|e| format!("GET {url}: {e}"))?
            .into_string()
            .map_err(|e| format!("GET {url}: {e}"))
    }

    fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        self.agent
            .post(url)
            .send_json(body.clone())
            .map_err(|e| format!("POST {url}: {e}"))?
            .into_json()
            .map_err(|e| format!("POST {url}: bad JSON: {e}"))
    }
}
