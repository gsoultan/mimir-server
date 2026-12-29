// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! AWS EC2: an on-demand GPU instance from the Deep Learning Base AMI,
//! booted with [`Machine::vm_script`]. It terminates itself when it powers
//! off. The four calls it takes are made through EC2's Query API.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::SystemTime;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use kinetio_http::client::Client;

use super::aws_auth::{env, sign, Credentials, Finder};
use super::config::Config;
use super::machine::{Machine, TAG};
use super::rest::form;
use super::xml::{self, Element};

/// AWS's Deep Learning Base AMI, which carries NVIDIA's driver and CUDA;
/// the newest is used.
const IMAGE: &str = "Deep Learning Base OSS Nvidia Driver GPU AMI (Ubuntu 22.04) *";

/// The EC2 Query API version the calls are written for.
const VERSION: &str = "2016-11-15";

/// The parameters of a call, in the order they are sent and signed.
type Params = BTreeMap<String, String>;

/// Why a call failed.
enum Refused {
    /// An error EC2 answered with.
    Said {
        code: String,
        message: String,
    },
    Other(String),
}

impl Refused {
    fn is_not_found(&self) -> bool {
        matches!(self, Refused::Said { code, .. } if code == "InvalidInstanceID.NotFound")
    }
}

impl From<Refused> for String {
    /// Keeps what AWS said and drops the request's details.
    fn from(refused: Refused) -> String {
        match refused {
            Refused::Said { code, message } if code == "VcpuLimitExceeded" => format!(
                "{message}: ask AWS to raise the account's quota for G instances under Service Quotas → Amazon EC2 → Running On-Demand G and VT instances"
            ),
            Refused::Said { code, message } => format!("{code}: {message}"),
            Refused::Other(said) => said,
        }
    }
}

fn param(params: &mut Params, name: impl Into<String>, value: impl Into<String>) {
    params.insert(name.into(), value.into());
}

/// `Filter.N` parameters: each a name and what it may be.
fn filters(all: &[(&str, &[&str])]) -> Params {
    let mut params = Params::new();
    for (i, (name, values)) in (1..).zip(all) {
        param(&mut params, format!("Filter.{i}.Name"), *name);
        for (j, value) in (1..).zip(*values) {
            param(&mut params, format!("Filter.{i}.Value.{j}"), *value);
        }
    }
    params
}

/// The image to boot from.
#[derive(Debug, PartialEq, Eq)]
struct Image {
    id: String,
    /// The disk it boots from, and that disk's size in GB.
    root: String,
    size: i32,
}

/// The image made last of those listed.
fn newest_image(answer: &Element) -> Option<Image> {
    let made = |i: &&Element| i.text_at(&["creationDate"]).to_owned();
    // The first of those made at the same moment, as Go picks.
    let newest =
        answer.items(&["imagesSet"]).reduce(
            |most, i| {
                if made(&i) > made(&most) {
                    i
                } else {
                    most
                }
            },
        )?;
    let root = newest.text_at(&["rootDeviceName"]);
    let size = newest
        .items(&["blockDeviceMapping"])
        .filter(|d| d.text_at(&["deviceName"]) == root)
        .filter_map(|d| d.text_at(&["ebs", "volumeSize"]).parse().ok())
        .max()
        .unwrap_or(0);
    Some(Image {
        id: newest.text_at(&["imageId"]).to_owned(),
        root: root.to_owned(),
        size,
    })
}

/// Asks for one instance of `m` from `image`, with a root disk of at least
/// 100 GB for the program, datasets and checkpoints.
fn run_input(m: &Machine, image: &Image) -> Params {
    let mut params = Params::new();
    let size = image.size.max(100).to_string();
    let script = STANDARD.encode(m.vm_script());
    for (name, value) in [
        ("ImageId", image.id.as_str()),
        ("InstanceType", &m.gpu),
        ("MinCount", "1"),
        ("MaxCount", "1"),
        ("UserData", &script),
        // Powering off, when the worker stops or the time is up, ends it.
        ("InstanceInitiatedShutdownBehavior", "terminate"),
        ("BlockDeviceMapping.1.DeviceName", &image.root),
        ("BlockDeviceMapping.1.Ebs.VolumeSize", &size),
        ("BlockDeviceMapping.1.Ebs.VolumeType", "gp3"),
        ("BlockDeviceMapping.1.Ebs.DeleteOnTermination", "true"),
        ("MetadataOptions.HttpTokens", "required"),
    ] {
        param(&mut params, name, value);
    }
    for (i, kind) in [(1, "instance"), (2, "volume")] {
        for (name, value) in [
            ("ResourceType", kind),
            ("Tag.1.Key", TAG),
            ("Tag.1.Value", &m.worker_id),
            ("Tag.2.Key", "Name"),
            ("Tag.2.Value", &m.name),
        ] {
            param(&mut params, format!("TagSpecification.{i}.{name}"), value);
        }
    }
    params
}

/// EC2's address in `region`, or the one the environment names.
fn endpoint(region: &str) -> String {
    let named = env("AWS_ENDPOINT_URL_EC2").or_else(|| env("AWS_ENDPOINT_URL"));
    named.unwrap_or_else(|| {
        let china = if region.starts_with("cn-") { ".cn" } else { "" };
        format!("https://ec2.{region}.amazonaws.com{china}/")
    })
}

#[derive(Debug)]
pub(super) struct Aws {
    http: Client,
    /// Where the console's own credentials come from.
    finder: Finder,
    /// Those last found, kept while they last.
    own: RefCell<Option<Credentials>>,
    /// An address to call instead of EC2's own, for tests.
    at: Option<String>,
}

impl Aws {
    pub fn new(http: Client) -> Aws {
        Aws {
            finder: Finder::new(http.clone()),
            http,
            own: RefCell::default(),
            at: None,
        }
    }

    async fn credentials(&self, config: &Config) -> Result<Credentials, Refused> {
        if !config.token_id.is_empty() {
            return Ok(Credentials::fixed(&config.token_id, &config.token_secret));
        }
        let kept = self.own.borrow().clone();
        if let Some(kept) = kept.filter(|c| c.lasts(SystemTime::now())) {
            return Ok(kept);
        }
        let found = self.finder.find(&config.region).await;
        let found = found.map_err(|e| Refused::Other(format!("AWS credentials: {e}")))?;
        self.own.replace(Some(found.clone()));
        Ok(found)
    }

    /// Makes one call and reads its answer.
    async fn call(
        &self,
        config: &Config,
        action: &str,
        mut params: Params,
    ) -> Result<Element, Refused> {
        let region = config.region.as_str();
        if region.is_empty() {
            let why = "choose the AWS region to start machines in";
            return Err(Refused::Other(why.to_owned()));
        }
        param(&mut params, "Action", action);
        param(&mut params, "Version", VERSION);
        let body = form(params.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let url = self.at.clone().unwrap_or_else(|| endpoint(region));
        let credentials = self.credentials(config).await?;
        let mut request = self.http.post(&url);
        let headers = sign(&credentials, &url, &body, "ec2", region, SystemTime::now());
        for (name, value) in headers.iter().flatten() {
            request = request.header(name, value);
        }
        let answer = request
            .body(body)
            .send()
            .await
            .map_err(|e| Refused::Other(e.to_string()))?;
        let read = answer.text().and_then(xml::parse);
        let status = answer.status();
        if status.as_u16() == 200 {
            return read.ok_or_else(|| Refused::Other("AWS sent a damaged answer".to_owned()));
        }
        let error = read.as_ref().and_then(|r| r.at(&["Errors", "Error"]));
        Err(match error {
            Some(error) => Refused::Said {
                code: error.text_at(&["Code"]).to_owned(),
                message: error.text_at(&["Message"]).to_owned(),
            },
            None => {
                let (number, reason) = (status.as_u16(), status.reason());
                Refused::Other(format!("AWS answered {number} {reason}"))
            }
        })
    }

    pub async fn start(&self, config: &Config, m: &Machine) -> Result<String, String> {
        let mut params = filters(&[
            ("name", &[IMAGE]),
            ("architecture", &["x86_64"]),
            ("state", &["available"]),
        ]);
        param(&mut params, "Owner.1", "amazon");
        let images = self.call(config, "DescribeImages", params).await?;
        let image = newest_image(&images)
            .ok_or_else(|| format!("AWS has no Deep Learning Base AMI in {}", config.region))?;
        let made = self
            .call(config, "RunInstances", run_input(m, &image))
            .await?;
        let first = made.items(&["instancesSet"]).next();
        first
            .map(|i| i.text_at(&["instanceId"]).to_owned())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "AWS gave no instance id".to_owned())
    }

    pub async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let params = Params::from([("InstanceId.1".to_owned(), id.to_owned())]);
        let answer = match self.call(config, "DescribeInstances", params).await {
            Ok(answer) => answer,
            Err(refused) if refused.is_not_found() => return Ok(Some(None)),
            Err(refused) => return Err(refused.into()),
        };
        let mut states = instances(&answer).map(|i| i.text_at(&["instanceState", "name"]));
        let state = states.find(|s| !s.is_empty());
        let over = state
            .is_none_or(|s| matches!(s, "shutting-down" | "terminated" | "stopping" | "stopped"));
        Ok(over.then_some(None))
    }

    pub async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let params = Params::from([("InstanceId.1".to_owned(), id.to_owned())]);
        match self.call(config, "TerminateInstances", params).await {
            Err(refused) if !refused.is_not_found() => Err(refused.into()),
            _ => Ok(()),
        }
    }

    pub async fn find(&self, config: &Config, worker_id: &str) -> Result<Option<String>, String> {
        let params = filters(&[
            (&format!("tag:{TAG}"), &[worker_id]),
            ("instance-state-name", &["pending", "running"]),
        ]);
        let answer = self.call(config, "DescribeInstances", params).await?;
        let first = instances(&answer).next();
        Ok(first.map(|i| i.text_at(&["instanceId"]).to_owned()))
    }
}

/// The instances an answer lists.
fn instances(answer: &Element) -> impl Iterator<Item = &Element> {
    let reservations = answer.items(&["reservationSet"]);
    reservations.flat_map(|r| r.items(&["instancesSet"]))
}

#[cfg(test)]
impl Aws {
    pub fn at(base: &str) -> Aws {
        let mut aws = Aws::new(Client::new());
        aws.at = Some(base.to_owned());
        aws
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::tests::machine;
    use super::*;

    #[test]
    fn a_machine_is_asked_for_as_go_asks() {
        let go = include_str!("../../testdata/aws.json");
        let go: serde_json::Value = serde_json::from_str(go).unwrap();
        let mut m = machine();
        m.gpu = "g6.xlarge".to_owned();
        let image = Image {
            id: "ami-new".to_owned(),
            root: "/dev/sda1".to_owned(),
            size: 120,
        };
        let mut params = run_input(&m, &image);
        param(&mut params, "Action", "RunInstances");
        param(&mut params, "Version", VERSION);
        param(&mut params, "Odd", "a b+c~d*e/f:g=é&(x)");
        let body = form(params.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        assert_eq!(body, go["body"].as_str().unwrap());
    }

    #[test]
    fn the_newest_image_is_booted() {
        let image = |id: &str, made: &str, disks: &str| {
            format!("<item><imageId>{id}</imageId><creationDate>{made}</creationDate><rootDeviceName>/dev/sda1</rootDeviceName><blockDeviceMapping>{disks}</blockDeviceMapping></item>")
        };
        let disk = |name: &str, size: i32| {
            format!("<item><deviceName>{name}</deviceName><ebs><volumeSize>{size}</volumeSize></ebs></item>")
        };
        let list = [
            image("ami-old", "2025-01-01", ""),
            image(
                "ami-new",
                "2026-01-01",
                &(disk("/dev/sda1", 65) + &disk("/dev/sdb", 500)),
            ),
            image("ami-mid", "2025-06-01", ""),
        ];
        let answer = format!("<R><imagesSet>{}</imagesSet></R>", list.concat());
        let newest = newest_image(&xml::parse(&answer).unwrap()).unwrap();
        assert_eq!((newest.id.as_str(), newest.size), ("ami-new", 65));
        assert_eq!(newest_image(&xml::parse("<R/>").unwrap()), None);
    }
}
