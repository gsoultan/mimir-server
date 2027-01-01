// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The providers with a JSON or XML API, against small stand-ins for them.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use kinetio_http::client::Client;
use serde_json::{json, Value};

use super::super::aws::Aws;
use super::super::aws_auth::Finder;
use super::super::gcp::Gcp;
use super::super::lambda::Lambda;
use super::super::rest::Web;
use super::super::runpod::{self, RunPod};
use super::super::vast::{self, Vast};
use super::super::{Config, Found};
use super::{machine, machine_name, old_name, TOGETHER, WORKER};

/// One request a stand-in got.
#[derive(Debug, Clone)]
struct Got {
    /// "METHOD /path", without the query.
    what: String,
    query: String,
    auth: String,
    body: Vec<u8>,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    /// A form's fields.
    fn form(&self) -> HashMap<String, String> {
        let text = |s: &str| {
            let mut bytes = s.replace('+', " ").into_bytes();
            while let Some(at) = bytes.iter().position(|b| *b == b'%') {
                let hex = std::str::from_utf8(&bytes[at + 1..at + 3]).unwrap();
                let byte = u8::from_str_radix(hex, 16).unwrap();
                assert_ne!(byte, b'%');
                bytes.splice(at..at + 3, [byte]);
            }
            String::from_utf8(bytes).unwrap()
        };
        let body = String::from_utf8(self.body.clone()).unwrap();
        body.split('&')
            .map(|p| p.split_once('=').unwrap())
            .map(|(k, v)| (text(k), text(v)))
            .collect()
    }
}

type Seen = Arc<Mutex<Vec<Got>>>;

/// Answers one request a connection until the test ends.
fn serve(answer: impl Fn(&Got) -> (u16, String) + Send + 'static) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let kept = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let Some(got) = read(&stream) else { continue };
            kept.lock().unwrap().push(got.clone());
            let (status, body) = answer(&got);
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all((head + &body).as_bytes());
        }
    });
    (base, seen)
}

fn read(stream: &TcpStream) -> Option<Got> {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut words = first.split(' ');
    let (method, target) = (words.next()?, words.next()?);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut got = Got {
        what: format!("{method} {path}"),
        query: query.to_owned(),
        auth: String::new(),
        body: Vec::new(),
    };
    let mut size = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        match name.to_lowercase().as_str() {
            "authorization" => value.clone_into(&mut got.auth),
            "content-length" => size = value.parse().unwrap(),
            _ => {}
        }
    }
    got.body = vec![0; size];
    reader.read_exact(&mut got.body).ok()?;
    Some(got)
}

/// A JSON API with an answer for each "METHOD /path"; a number is a status
/// with no body, and the rest is not found.
fn api<const N: usize>(answers: [(&str, Value); N]) -> (String, Seen) {
    let answers: HashMap<String, Value> = answers
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    serve(move |got| match answers.get(&got.what) {
        None => (404, r#"{"error":"no such thing"}"#.to_owned()),
        Some(Value::Number(status)) => (status.as_u64().unwrap() as u16, String::new()),
        Some(answer) => (200, answer.to_string()),
    })
}

fn with_key(key: &str) -> Config {
    Config {
        token_secret: key.to_owned(),
        ..Config::default()
    }
}

#[kinetio::test]
async fn runpod() {
    let (base, seen) = api([
        ("POST /pods", json!({"id": "pod1"})),
        (
            "GET /pods/pod1",
            json!({"id": "pod1", "desiredStatus": "RUNNING"}),
        ),
        ("DELETE /pods/pod1", json!(204)),
        ("DELETE /pods/bad", json!(500)),
        (
            "GET /pods",
            json!([{"id": "pod0", "name": "other"}, {"id": "pod1", "name": "mimir-worker-0b9e6c3a", "desiredStatus": "RUNNING"}]),
        ),
    ]);
    let (r, c, mut m) = (RunPod::at(&base), with_key("rpa_key"), machine());
    m.gpu = "NVIDIA A100 80GB PCIe:4".to_owned();
    m.gpus = 4;
    assert_eq!(r.start(&c, &m).await.unwrap(), "pod1");
    let made = seen.lock().unwrap()[0].clone();
    assert_eq!(made.auth, "Bearer rpa_key");
    assert_eq!(
        made.json(),
        json!({
            "name": m.name, "imageName": "nvidia/cuda:12.4.1-runtime-ubuntu22.04",
            "gpuTypeIds": ["NVIDIA A100 80GB PCIe"], "gpuCount": 4, "cloudType": "SECURE",
            "containerDiskInGb": 20, "volumeInGb": 0,
            "env": {"MIMIR_DEVICE": "gpu", "MIMIR_WORKER_SECRET": "mimirw_abc"},
            "dockerStartCmd": ["sh", "-c", m.container_script(runpod::LEAVE)],
        })
    );
    assert_eq!(r.exited(&c, "pod1").await, Ok(None));
    assert_eq!(r.exited(&c, "gone").await, Ok(Some(None)));
    let found = Found {
        id: "pod1".to_owned(),
        shared: true,
    };
    assert_eq!(r.find(&c, WORKER).await, Ok(vec![found]));
    assert_eq!(r.find(&c, "another-worker").await, Ok(Vec::new()));
    assert_eq!(r.stop(&c, "pod1").await, Ok(()));
    assert_eq!(r.stop(&c, "gone").await, Ok(()), "it is gone already");
    assert_eq!(r.stop(&c, "bad").await.unwrap_err(), "no answer (HTTP 500)");
    // An address nobody listens on is an error, soon.
    let nobody = RunPod::at("http://127.0.0.1:1");
    assert!(nobody.stop(&c, "pod1").await.is_err());
}

#[kinetio::test]
async fn lambda() {
    let (base, seen) = api([
        (
            "POST /instance-operations/launch",
            json!({"data": {"instance_ids": ["i1"]}}),
        ),
        (
            "GET /instances/i1",
            json!({"data": {"id": "i1", "status": "terminated"}}),
        ),
        (
            "GET /instances/i2",
            json!({"data": {"id": "i2", "status": "active"}}),
        ),
        ("POST /instance-operations/terminate", json!({"data": {}})),
        (
            "GET /instances",
            json!({"data": [{"id": "i1", "name": "mimir-worker-0b9e6c3a", "status": "active"}]}),
        ),
    ]);
    let (l, mut c, mut m) = (Lambda::at(&base), with_key("secret_k"), machine());
    c.ssh_key = "me".to_owned();
    (m.gpu, m.region) = ("gpu_1x_a10".to_owned(), "us-east-1".to_owned());
    assert_eq!(l.start(&c, &m).await.unwrap(), "i1");
    assert_eq!(
        seen.lock().unwrap()[0].json(),
        json!({
            "region_name": "us-east-1", "instance_type_name": "gpu_1x_a10",
            "ssh_key_names": ["me"], "name": m.name, "user_data": m.vm_script(),
            "tags": [{"key": "mimir-worker-id", "value": WORKER}],
        })
    );
    assert_eq!(l.exited(&c, "i1").await, Ok(Some(None)));
    assert_eq!(l.exited(&c, "i2").await, Ok(None));
    assert_eq!(l.find(&c, WORKER).await.unwrap()[0].id, "i1");
    assert_eq!(l.stop(&c, "i1").await, Ok(()));
    let last = seen.lock().unwrap().last().unwrap().json();
    assert_eq!(last, json!({"instance_ids": ["i1"]}));
}

#[kinetio::test]
async fn vast() {
    let (base, seen) = api([
        (
            "POST /bundles/",
            json!({"offers": [{"id": 42, "dph_total": 0.31}]}),
        ),
        (
            "PUT /asks/42/",
            json!({"success": true, "new_contract": 777}),
        ),
        (
            "GET /instances/777/",
            json!({"instances": {"id": 777, "actual_status": "running"}}),
        ),
        (
            "GET /instances/778/",
            json!({"instances": [{"id": 778, "actual_status": "exited"}]}),
        ),
        ("DELETE /instances/777/", json!({"success": true})),
        (
            "GET /instances/",
            json!({"instances": [{"id": 777, "label": "mimir-worker-0b9e6c3a"}]}),
        ),
    ]);
    let (v, c, mut m) = (Vast::at(&base), with_key("vk"), machine());
    m.gpu = "RTX 4090:4".to_owned();
    m.gpus = 4;
    assert_eq!(v.start(&c, &m).await.unwrap(), "777");
    let calls = seen.lock().unwrap().clone();
    let search = calls[0].json();
    assert_eq!(search["gpu_name"]["in"], json!(["RTX 4090", "RTX_4090"]));
    assert_eq!(search["num_gpus"]["eq"], 4);
    let ask = calls[1].json();
    let flags = "-e MIMIR_DEVICE=gpu -e MIMIR_WORKER_SECRET=mimirw_abc";
    assert_eq!(
        (&ask["env"], &ask["runtype"]),
        (&json!(flags), &json!("args"))
    );
    assert_eq!(ask["label"], json!(m.name));
    assert_eq!(v.exited(&c, "777").await, Ok(None));
    assert_eq!(v.exited(&c, "778").await, Ok(Some(None)));
    assert_eq!(v.exited(&c, "1").await, Ok(Some(None)));
    assert_eq!(v.find(&c, WORKER).await.unwrap()[0].id, "777");
    assert_eq!(v.stop(&c, "777").await, Ok(()));
    m.env.insert("ODD".to_owned(), "a b".to_owned());
    assert_eq!(
        v.start(&c, &m).await.unwrap_err(),
        "ODD can't be passed to Vast.ai"
    );

    let (base, _) = api([("POST /bundles/", json!({"offers": []}))]);
    let said = Vast::at(&base).start(&c, &m).await.unwrap_err();
    assert_eq!(said, "no RTX 4090:4 is for rent on Vast.ai right now");
    let (base, _) = api([]);
    let said = Vast::at(&base).start(&c, &m).await.unwrap_err();
    assert_eq!(said, "looking for a RTX 4090:4: not found: no such thing");
}

/// Where a machine is known by its name alone, those of workers made at the
/// same time are told apart. One with the name that an earlier version gave
/// comes last, as it may be any of theirs.
#[kinetio::test]
async fn machines_are_known_by_their_names() {
    let [one, two] = TOGETHER.map(machine_name);
    let old = old_name(TOGETHER[0]);
    let named = [(1, &old), (2, &two), (3, &one)];
    let pods = named.map(|(id, name)| json!({"id": id.to_string(), "name": name}));
    let instances = named.map(|(id, name)| json!({"id": id, "label": name}));
    let (runpod, _) = api([("GET /pods", json!(pods))]);
    let (lambda, _) = api([("GET /instances", json!({"data": pods}))]);
    let (vast, _) = api([("GET /instances/", json!({"instances": instances}))]);
    let c = with_key("k");
    for (worker, own) in TOGETHER.into_iter().zip(["3", "2"]) {
        let expected = [
            Found::sure(own),
            Found {
                id: "1".to_owned(),
                shared: true,
            },
        ];
        for found in [
            RunPod::at(&runpod).find(&c, worker).await,
            Lambda::at(&lambda).find(&c, worker).await,
            Vast::at(&vast).find(&c, worker).await,
        ] {
            assert_eq!(found.unwrap(), expected, "{worker}");
        }
    }
}

/// A service account with the throwaway key in testdata/.
fn account() -> Config {
    let go = include_str!("../../../testdata/gcp.json");
    let go: Value = serde_json::from_str(go).unwrap();
    let key = go["pkcs8"].as_str().unwrap();
    let key = format!("-----BEGIN PRIVATE KEY-----\n{key}\n-----END PRIVATE KEY-----\n");
    let account = json!({
        "project_id": "proj",
        "client_email": "mimir@proj.iam.gserviceaccount.com",
        "private_key": key,
    });
    Config {
        region: "us-central1-a".to_owned(),
        ..with_key(&account.to_string())
    }
}

const ZONE: &str = "/projects/proj/zones/us-central1-a";

#[kinetio::test]
async fn gcp() {
    let at = |what: &str, path: &str| format!("{what} {ZONE}{path}");
    let vm = "/instances/mimir-worker-0b9e6c3a";
    let (base, seen) = api([
        (
            "POST /token",
            json!({"access_token": "ya29", "expires_in": 3600}),
        ),
        (
            &at("POST", "/instances"),
            json!({"name": "op1", "status": "RUNNING"}),
        ),
        (
            &at("POST", "/operations/op1/wait"),
            json!({"name": "op1", "status": "DONE"}),
        ),
        (&at("GET", vm), json!({"status": "TERMINATED"})),
        (&at("DELETE", vm), json!({"name": "op2"})),
        (
            &at("GET", "/instances"),
            json!({"items": [{"name": "mimir-worker-0b9e6c3a"}]}),
        ),
    ]);
    let (g, c, mut m) = (Gcp::at(&base), account(), machine());
    (m.gpu, m.region) = ("nvidia-tesla-t4".to_owned(), "us-central1-a".to_owned());
    let id = g.start(&c, &m).await.unwrap();
    assert_eq!(id, m.name);
    assert_eq!(g.exited(&c, &id).await, Ok(Some(None)));
    assert_eq!(g.find(&c, WORKER).await, Ok(vec![Found::sure(&*id)]));
    assert_eq!(g.stop(&c, &id).await, Ok(()));
    let calls = seen.lock().unwrap().clone();
    let what: Vec<&str> = calls.iter().map(|c| c.what.as_str()).collect();
    assert_eq!(what[0], "POST /token", "it signs in once");
    assert_eq!(what.iter().filter(|w| w.contains("token")).count(), 1);
    assert_eq!((what.len(), calls[1].auth.as_str()), (6, "Bearer ya29"));
    assert_eq!(calls[0].form()["assertion"].split('.').count(), 3);
    let filter = "filter=labels.mimir-worker-id%20%3D%20%220b9e6c3a-1111-4222-8333-944445555666%22";
    assert_eq!(calls[4].query, filter);

    // The zone having no GPU free fails the start.
    let full = json!({"name": "op1", "status": "DONE", "error": {"errors": [{"code": "ZONE_RESOURCE_POOL_EXHAUSTED", "message": "no T4"}]}});
    let (base, _) = api([
        (
            "POST /token",
            json!({"access_token": "ya29", "expires_in": 3600}),
        ),
        (&at("POST", "/instances"), full),
    ]);
    let said = Gcp::at(&base).start(&c, &m).await.unwrap_err();
    assert_eq!(said, "ZONE_RESOURCE_POOL_EXHAUSTED: no T4");
    let refused = json!({"error": "invalid_grant", "error_description": "no such account"});
    let (base, _) = api([("POST /token", refused)]);
    let said = Gcp::at(&base).start(&c, &m).await.unwrap_err();
    assert_eq!(said, "Google refused the service account: no such account");
}

/// EC2 refusing a call.
fn refused(code: &str, said: &str) -> (u16, String) {
    let error = format!("<Error><Code>{code}</Code><Message>{said}</Message></Error>");
    (
        400,
        format!("<Response><Errors>{error}</Errors></Response>"),
    )
}

/// What the stand-in for EC2 answers.
fn ec2(got: &Got, state: &str) -> (u16, String) {
    let form = got.form();
    assert!(got
        .auth
        .starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/"));
    assert!(got.auth.contains("/eu-west-1/ec2/aws4_request"));
    assert_eq!(form["Version"], "2016-11-15");
    let id = form.get("InstanceId.1").map(String::as_str);
    match (form["Action"].as_str(), id) {
        ("DescribeImages", _) => {
            assert_eq!(form["Owner.1"], "amazon");
            assert!(form["Filter.1.Value.1"].starts_with("Deep Learning Base OSS"));
            (200, "<DescribeImagesResponse><imagesSet>
<item><imageId>ami-1</imageId><creationDate>2025-01-01</creationDate></item>
<item><imageId>ami-2</imageId><creationDate>2026-01-01</creationDate><rootDeviceName>/dev/sda1</rootDeviceName>
<blockDeviceMapping><item><deviceName>/dev/sda1</deviceName><ebs><volumeSize>150</volumeSize></ebs></item></blockDeviceMapping></item>
</imagesSet></DescribeImagesResponse>".to_owned())
        }
        ("RunInstances", _) => {
            assert_eq!(form["ImageId"], "ami-2");
            assert_eq!(form["BlockDeviceMapping.1.Ebs.VolumeSize"], "150");
            (200, "<RunInstancesResponse><instancesSet><item><instanceId>i-123</instanceId></item></instancesSet></RunInstancesResponse>".to_owned())
        }
        ("DescribeInstances", Some("i-gone")) => refused("InvalidInstanceID.NotFound", "gone"),
        ("DescribeInstances", _) => (200, format!("<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-123</instanceId><instanceState><name>{state}</name></instanceState></item></instancesSet></item></reservationSet></DescribeInstancesResponse>")),
        ("TerminateInstances", Some("i-quota")) => refused("VcpuLimitExceeded", "too many"),
        ("TerminateInstances", Some("i-odd")) => (503, "busy".to_owned()),
        ("TerminateInstances", _) => (200, "<TerminateInstancesResponse/>".to_owned()),
        (other, _) => panic!("unexpected {other}"),
    }
}

fn on_ec2() -> Config {
    Config {
        provider: "aws".to_owned(),
        region: "eu-west-1".to_owned(),
        token_id: "AKIAEXAMPLE".to_owned(),
        ..with_key("secret")
    }
}

#[kinetio::test]
async fn aws() {
    let state = Arc::new(Mutex::new("running"));
    let told = state.clone();
    let (base, seen) = serve(move |got| ec2(got, *told.lock().unwrap()));
    let (a, c) = (Aws::at(&base), on_ec2());
    let id = a.start(&c, &machine()).await.unwrap();
    assert_eq!(id, "i-123");
    assert_eq!(a.find(&c, WORKER).await, Ok(vec![Found::sure(&*id)]));
    let asked = seen.lock().unwrap().last().unwrap().form();
    assert_eq!(asked["Filter.1.Name"], "tag:mimir-worker-id");
    assert_eq!(
        (&*asked["Filter.2.Value.1"], &*asked["Filter.2.Value.2"]),
        ("pending", "running")
    );
    assert_eq!(a.exited(&c, &id).await, Ok(None));
    *state.lock().unwrap() = "terminated";
    assert_eq!(a.exited(&c, &id).await, Ok(Some(None)));
    assert_eq!(a.exited(&c, "i-gone").await, Ok(Some(None)));
    assert_eq!(a.stop(&c, &id).await, Ok(()));
    let said = a.stop(&c, "i-quota").await.unwrap_err();
    assert!(said.starts_with("too many: ask AWS to raise") && said.contains("Service Quotas"));
    let said = a.stop(&c, "i-odd").await.unwrap_err();
    assert_eq!(said, "AWS answered 503 Service Unavailable");
    let nowhere = Config {
        region: String::new(),
        ..c
    };
    let said = a.stop(&nowhere, &id).await.unwrap_err();
    assert_eq!(said, "choose the AWS region to start machines in");
}

/// EC2 takes a while to know a new instance, which seems to be gone until
/// then.
#[kinetio::test]
async fn a_new_instance_is_known_once_it_is_started() {
    let asked = Mutex::new(0);
    let (base, _) = serve(move |got| {
        if got.form()["Action"] == "DescribeInstances" {
            let mut asked = asked.lock().unwrap();
            *asked += 1;
            if *asked < 3 {
                return refused("InvalidInstanceID.NotFound", "no such instance");
            }
        }
        ec2(got, "pending")
    });
    let (a, c) = (Aws::at(&base), on_ec2());
    let id = a.start(&c, &machine()).await.unwrap();
    assert_eq!(a.exited(&c, &id).await, Ok(None));
}

/// The calls that make a machine go through the client that waits for as
/// long as that takes. The other one is known here by the short answers it
/// takes.
#[kinetio::test]
async fn a_machine_is_waited_for_while_it_is_made() {
    let web = || Web {
        quick: Client::builder().max_response_size(2000).build(),
        patient: Client::new(),
    };
    let long = " ".repeat(4000);
    let (c, mut m) = (with_key("key"), machine());
    let (base, _) = api([("POST /pods", json!({"id": "pod1", "more": long}))]);
    let made = RunPod::over(web(), &base).start(&c, &m).await;
    assert_eq!(made.unwrap(), "pod1");

    let launched = json!({"data": {"instance_ids": ["i1"]}, "more": long});
    let (base, _) = api([("POST /instance-operations/launch", launched)]);
    let made = Lambda::over(web(), &base).start(&c, &m).await;
    assert_eq!(made.unwrap(), "i1");

    let rented = json!({"success": true, "new_contract": 777, "more": long});
    let (base, _) = api([
        ("POST /bundles/", json!({"offers": [{"id": 42}]})),
        ("PUT /asks/42/", rented),
    ]);
    let made = Vast::over(web(), &base).start(&c, &m).await;
    assert_eq!(made.unwrap(), "777");

    let operation = |status: &str| json!({"name": "op1", "status": status, "more": long});
    let token = json!({"access_token": "ya29", "expires_in": 3600});
    let (base, _) = api([
        ("POST /token", token),
        (&format!("POST {ZONE}/instances"), operation("RUNNING")),
        (
            &format!("POST {ZONE}/operations/op1/wait"),
            operation("DONE"),
        ),
    ]);
    (m.gpu, m.region) = ("nvidia-l4".to_owned(), "us-central1-a".to_owned());
    let made = Gcp::over(web(), &base).start(&account(), &m).await;
    assert_eq!(made.unwrap(), m.name);

    let (base, _) = serve(move |got| {
        let (status, answer) = ec2(got, "running");
        let made = got.form()["Action"] == "RunInstances";
        (status, answer + if made { &long } else { "" })
    });
    let made = Aws::over(web(), &base).start(&on_ec2(), &m).await;
    assert_eq!(made.unwrap(), "i-123");
}

/// What a container of a provider that would go on being paid for does once
/// its worker ends, or is ended after its hours, or can't be fetched.
#[cfg(target_os = "linux")]
#[test]
fn a_container_stops_its_machine() {
    let said = |setup: &str, worker: &str, tool: &str, leave: &str| {
        let m = super::Machine {
            setup: setup.to_owned(),
            run: worker.to_owned(),
            timeout: std::time::Duration::from_secs(1),
            ..machine()
        };
        let script = m.container_script(leave);
        // It would wait for the console from then on.
        let script = script.replace("exec sleep infinity", "exit");
        // Nor does it wait here before it tries again.
        let script = format!("{tool}() {{ echo \"$@\"; }}\nsleep() {{ true; }}\n{script}");
        let said = std::process::Command::new("timeout")
            .args(["10", "sh", "-c", &script])
            .envs([("RUNPOD_POD_ID", "pod1"), ("CONTAINER_ID", "777")])
            .env("CONTAINER_API_KEY", "its-own")
            .output()
            .unwrap();
        String::from_utf8(said.stdout).unwrap()
    };
    let goes_on = said("true", "sleep 60", "runpodctl", runpod::LEAVE);
    assert!(goes_on.starts_with("pod stop pod1\n"), "{goes_on}");
    let ended = said("true", "true", "curl", vast::LEAVE);
    assert!(
        ended.starts_with("-fsS -X DELETE -H Authorization: Bearer its-own https://console.vast.ai/api/v0/instances/777/\n"),
        "{ended}"
    );
    // The console it gets the program from is gone.
    let setup = "echo asked\nfalse\necho got";
    let empty = said(setup, "echo taught", "runpodctl", runpod::LEAVE);
    let asked = "asked\n".repeat(5);
    assert!(
        empty.starts_with(&format!("{asked}pod stop pod1\n")),
        "{empty}"
    );
    // It was only away for a moment.
    let setup = "[ -z \"$try\" ] || [ $try = 3 ]\necho got";
    let late = said(setup, "echo taught", "runpodctl", runpod::LEAVE);
    assert!(late.starts_with("got\ntaught\npod stop pod1\n"), "{late}");
}

/// A console on EC2 uses its instance's role.
#[kinetio::test]
async fn an_instance_role_is_found() {
    let roles = "GET /latest/meta-data/iam/security-credentials/";
    let (base, _) = serve(move |got| {
        match got.what.as_str() {
        "PUT /latest/api/token" => (200, "tok".to_owned()),
        w if w == roles => (200, "mimir\n".to_owned()),
        w if w == format!("{roles}mimir") => (200, r#"{"Code":"Success","AccessKeyId":"ASIA1","SecretAccessKey":"s","Token":"t","Expiration":"2999-01-01T00:00:00Z"}"#.to_owned()),
        _ => (404, String::new()),
    }
    });
    let finder = Finder::new(Client::new());
    let found = finder.instance(&base).await.unwrap();
    assert!(found.lasts(std::time::SystemTime::now()));
    assert!(format!("{found:?}").contains("ASIA1"));
    let (base, _) = serve(|_| (404, String::new()));
    let said = finder.instance(&base).await.unwrap_err();
    assert_eq!(said, "no EC2 IMDS role found, EC2 IMDS answered HTTP 404");
}
