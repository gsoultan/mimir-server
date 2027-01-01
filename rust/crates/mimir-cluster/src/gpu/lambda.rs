// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Lambda Cloud (lambda.ai): an instance with Lambda Stack, which carries
//! NVIDIA's driver and CUDA, booted with [`Machine::vm_script`].

use kinetio_http::Method;
use serde_json::{json, Value};

use super::config::Config;
use super::machine::{names, Machine, TAG};
use super::rest::{escape, gone_is_fine, list, text, Refused, Rest, Web};
use super::Found;

#[derive(Debug)]
pub(super) struct Lambda(Rest);

impl Lambda {
    pub fn new(web: Web) -> Lambda {
        Lambda(Rest::new(web, "https://cloud.lambda.ai/api/v1"))
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let launch = json!({
            "region_name": m.region,
            "instance_type_name": m.gpu,
            "ssh_key_names": [config.ssh_key],
            "name": m.name,
            "user_data": m.vm_script(),
            "tags": [{"key": TAG, "value": m.worker_id}],
        });
        let token = &config.token_secret;
        let path = "/instance-operations/launch";
        let made = self
            .0
            .make(Method::Post, path, token, Some(&launch))
            .await?;
        let made = made.get("data").unwrap_or(&Value::Null);
        list(made, "instance_ids")
            .first()
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "Lambda Cloud gave no instance id".to_owned())
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let path = format!("/instances/{}", escape(id));
        match self
            .0
            .call(Method::Get, &path, &config.token_secret, None)
            .await
        {
            Ok(answer) => {
                let status = answer.get("data").map_or("", |d| text(d, "status"));
                let over = matches!(status, "terminated" | "terminating" | "preempted");
                Ok(over.then_some(None))
            }
            Err(Refused::NotFound(_)) => Ok(Some(None)),
            Err(refused) => Err(refused.into()),
        }
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let body = json!({"instance_ids": [id]});
        let (path, token) = ("/instance-operations/terminate", &config.token_secret);
        gone_is_fine(self.0.call(Method::Post, path, token, Some(&body)).await)
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        let all = self
            .0
            .call(Method::Get, "/instances", &config.token_secret, None)
            .await?;
        let mut found = Vec::new();
        for (name, shared) in names(worker_id) {
            let ours = |i: &&Value| {
                text(i, "name") == name
                    && !matches!(text(i, "status"), "terminated" | "terminating")
            };
            let ours = list(&all, "data").iter().filter(ours);
            found.extend(ours.map(|i| Found {
                id: text(i, "id").to_owned(),
                shared,
            }));
        }
        Ok(found)
    }
}

#[cfg(test)]
impl Lambda {
    pub fn at(base: &str) -> Lambda {
        Lambda::over(Web::default(), base)
    }

    pub fn over(web: Web, base: &str) -> Lambda {
        Lambda(Rest::new(web, base))
    }
}
