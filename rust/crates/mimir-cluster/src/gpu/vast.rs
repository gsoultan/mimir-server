// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Vast.ai: the cheapest verified offer of the GPU, running NVIDIA's CUDA
//! image, through its REST API.

use std::fmt::Write;

use kinetio_http::Method;
use serde_json::{json, Value};

use super::config::Config;
use super::machine::{names, Machine, CONTAINER_IMAGE};
use super::providers::gpu_name;
use super::rest::{escape, gone_is_fine, list, text, Refused, Rest, Web};
use super::Found;

/// Deletes the instance from inside, with the key Vast.ai gave it, which is
/// for this instance only. Stopping it would leave its disk to pay for.
pub(super) const LEAVE: &str = r#"if [ -n "$CONTAINER_API_KEY" ]; then curl -fsS -X DELETE -H "Authorization: Bearer $CONTAINER_API_KEY" "https://console.vast.ai/api/v0/instances/$CONTAINER_ID/"; fi"#;

#[derive(Debug)]
pub(super) struct Vast(Rest);

/// An instance's id, which is a number.
fn id_of(instance: &Value) -> Option<String> {
    let id = instance.get("id")?.as_i64().filter(|id| *id != 0)?;
    Some(id.to_string())
}

/// The machine's environment as the flags Vast.ai takes it in, which have
/// no quoting.
fn flags(m: &Machine) -> Result<String, String> {
    let mut flags = String::new();
    for (name, value) in m.all_env() {
        if value.contains([' ', '\t', '\n', '\'', '"']) {
            return Err(format!("{name} can't be passed to Vast.ai"));
        }
        let gap = if flags.is_empty() { "" } else { " " };
        let _ = write!(flags, "{gap}-e {name}={value}");
    }
    Ok(flags)
}

impl Vast {
    pub fn new(web: Web) -> Vast {
        Vast(Rest::new(web, "https://console.vast.ai/api/v0"))
    }

    /// The cheapest offer for the machine.
    async fn offer(&self, config: &Config, m: &Machine) -> Result<i64, String> {
        // Vast's own listings write GPU names with spaces, its examples
        // with underscores; ask for both.
        let gpu = gpu_name(&m.gpu);
        let mut names = vec![gpu.to_owned(), gpu.replace(' ', "_")];
        names.dedup();
        let search = json!({
            "gpu_name": {"in": names},
            "num_gpus": {"eq": m.gpus.max(1)},
            "rentable": {"eq": true},
            "rented": {"eq": false},
            "verified": {"eq": true},
            "cuda_max_good": {"gte": 12.4},
            "disk_space": {"gte": 20},
            "type": "ondemand",
            "order": [["dph_total", "asc"]],
            "limit": 5,
        });
        let token = &config.token_secret;
        let found = self
            .0
            .call(Method::Post, "/bundles/", token, Some(&search))
            .await
            .map_err(|e| format!("looking for a {}: {}", m.gpu, String::from(e)))?;
        list(&found, "offers")
            .first()
            .and_then(|o| o.get("id")?.as_i64())
            .ok_or_else(|| format!("no {} is for rent on Vast.ai right now", m.gpu))
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let offer = self.offer(config, m).await?;
        let ask = json!({
            "image": CONTAINER_IMAGE,
            "label": m.name,
            "disk": 20,
            "env": flags(m)?,
            "runtype": "args",
            "args": ["sh", "-c", m.container_script(LEAVE)],
        });
        let token = &config.token_secret;
        let path = format!("/asks/{offer}/");
        let made = self.0.make(Method::Put, &path, token, Some(&ask)).await?;
        let id = match made.get("new_contract") {
            Some(Value::String(id)) => id.clone(),
            Some(Value::Number(id)) => id.to_string(),
            _ => String::new(),
        };
        let rented = made.get("success").and_then(Value::as_bool);
        if rented != Some(true) || id.is_empty() {
            return Err("Vast.ai didn't rent the offer".to_owned());
        }
        Ok(id)
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let path = format!("/instances/{}/", escape(id));
        let answer = match self
            .0
            .call(Method::Get, &path, &config.token_secret, None)
            .await
        {
            Ok(answer) => answer,
            Err(Refused::NotFound(_)) => return Ok(Some(None)),
            Err(refused) => return Err(refused.into()),
        };
        // It is an object, or a list of one.
        let instance = match answer.get("instances") {
            Some(Value::Array(all)) => all.first(),
            one => one.filter(|i| id_of(i).is_some()),
        };
        let over = instance.is_none_or(|i| {
            matches!(text(i, "actual_status"), "exited" | "offline")
                || text(i, "intended_status") == "stopped"
        });
        Ok(over.then_some(None))
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let path = format!("/instances/{}/", escape(id));
        let token = &config.token_secret;
        gone_is_fine(self.0.call(Method::Delete, &path, token, None).await)
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        let all = self
            .0
            .call(Method::Get, "/instances/", &config.token_secret, None)
            .await?;
        let mut found = Vec::new();
        for (name, shared) in names(worker_id) {
            let ours = list(&all, "instances").iter();
            let ours = ours.filter(|i| text(i, "label") == name).filter_map(id_of);
            found.extend(ours.map(|id| Found { id, shared }));
        }
        Ok(found)
    }
}

#[cfg(test)]
impl Vast {
    pub fn at(base: &str) -> Vast {
        Vast::over(Web::default(), base)
    }

    pub fn over(web: Web, base: &str) -> Vast {
        Vast(Rest::new(web, base))
    }
}
