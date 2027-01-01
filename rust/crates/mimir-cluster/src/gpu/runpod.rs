// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! RunPod (runpod.io): a pod running NVIDIA's CUDA image, through its REST
//! API.

use kinetio_http::Method;
use serde_json::{json, Value};

use super::config::Config;
use super::machine::{names, Env, Machine, CONTAINER_IMAGE};
use super::providers::gpu_name;
use super::rest::{escape, gone_is_fine, text, Refused, Rest, Web};
use super::Found;

/// Stops the pod from inside, with the program every pod has for it and the
/// key RunPod gave it, which is for this pod only. The console then sees
/// that it stopped, and removes it.
pub(super) const LEAVE: &str = r#"if command -v runpodctl >/dev/null; then runpodctl pod stop "$RUNPOD_POD_ID" || runpodctl stop pod "$RUNPOD_POD_ID"; fi"#;

#[derive(Debug)]
pub(super) struct RunPod(Rest);

impl RunPod {
    pub fn new(web: Web) -> RunPod {
        RunPod(Rest::new(web, "https://rest.runpod.io/v1"))
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let env: Env = m.all_env().map(|(k, v)| (k.clone(), v.clone())).collect();
        let pod = json!({
            "name": m.name,
            "imageName": CONTAINER_IMAGE,
            "gpuTypeIds": [gpu_name(&m.gpu)],
            "gpuCount": m.gpus.max(1),
            "cloudType": "SECURE",
            "containerDiskInGb": 20,
            "volumeInGb": 0,
            "env": env,
            "dockerStartCmd": ["sh", "-c", m.container_script(LEAVE)],
        });
        let token = &config.token_secret;
        let made = self
            .0
            .make(Method::Post, "/pods", token, Some(&pod))
            .await?;
        match text(&made, "id") {
            "" => Err("RunPod gave no pod id".to_owned()),
            id => Ok(id.to_owned()),
        }
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let path = format!("/pods/{}", escape(id));
        match self
            .0
            .call(Method::Get, &path, &config.token_secret, None)
            .await
        {
            Ok(pod) => {
                let status = text(&pod, "desiredStatus");
                Ok(matches!(status, "EXITED" | "TERMINATED").then_some(None))
            }
            Err(Refused::NotFound(_)) => Ok(Some(None)),
            Err(refused) => Err(refused.into()),
        }
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let path = format!("/pods/{}", escape(id));
        let token = &config.token_secret;
        gone_is_fine(self.0.call(Method::Delete, &path, token, None).await)
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        let mut found = Vec::new();
        for (name, shared) in names(worker_id) {
            let path = format!("/pods?name={}", escape(&name));
            let token = &config.token_secret;
            let pods = self.0.call(Method::Get, &path, token, None).await?;
            let ours =
                |p: &&Value| text(p, "name") == name && text(p, "desiredStatus") != "TERMINATED";
            let ours = pods.as_array().into_iter().flatten().filter(ours);
            found.extend(ours.map(|p| Found {
                id: text(p, "id").to_owned(),
                shared,
            }));
        }
        Ok(found)
    }
}

#[cfg(test)]
impl RunPod {
    pub fn at(base: &str) -> RunPod {
        RunPod::over(Web::default(), base)
    }

    pub fn over(web: Web, base: &str) -> RunPod {
        RunPod(Rest::new(web, base))
    }
}
