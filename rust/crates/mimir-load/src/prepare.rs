// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Getting the server ready: the owner, the teams with their models, and
//! the language model.

use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ferrostat::random::Rng;
use ferrostat::tensor::Tape;
use kinetio_http::client::Client;
use mimir_api::mimir::v1 as api;
use mimir_arch::kinds::network::Net;
use mimir_arch::module::Spec;
use mimir_data::gorand::{Pcg, Rand};

use crate::call::{Caller, Failed};
use crate::config::Config;
use crate::load;
use crate::say::spell;

/// What the load runs as in one team.
pub struct Team {
    /// The admin, signed in.
    pub session: Caller,
    /// The admin's API key.
    pub app: Caller,
    pub models: Vec<api::Model>,
}

/// A number no earlier run used, for the names of what this one makes.
pub fn stamp() -> u128 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_nanos())
}

/// Signs in as the owner, setting the server up first when nobody has.
pub async fn owner(http: &Client, c: &Config) -> Result<Caller, String> {
    let mut own = Caller::new(&c.server);
    let state: api::GetSetupStateResponse = own
        .call(
            http,
            "AuthService/GetSetupState",
            &api::GetSetupStateRequest::default(),
        )
        .await?;
    if !state.needs_setup {
        let q = api::SignInRequest {
            email: c.owner_email.clone(),
            password: c.password.clone(),
        };
        let _: api::SignInResponse = own
            .sign_in(http, "AuthService/SignIn", &q)
            .await
            .map_err(|e| format!("sign in as {}: {e}", c.owner_email))?;
        return Ok(own);
    }
    if c.setup_token.is_empty() {
        return Err("the server needs setting up: give -setup-token".into());
    }
    let q = api::SetupRequest {
        email: c.owner_email.clone(),
        name: "Load test".into(),
        password: c.password.clone(),
        setup_token: c.setup_token.clone(),
        ..Default::default()
    };
    let _: api::SetupResponse = own
        .sign_in(http, "AuthService/Setup", &q)
        .await
        .map_err(|e| format!("set up: {e}"))?;
    Ok(own)
}

/// Makes a key that may ask any model, and a caller that uses it.
pub async fn key(http: &Client, who: &Caller, name: &str) -> Result<Caller, Failed> {
    let q = api::CreateApiKeyRequest {
        name: format!("{name} {}", stamp()),
        access: Some(api::Access {
            role: api::Role::Viewer,
            all_models: true,
            ..Default::default()
        }),
    };
    let made: api::CreateApiKeyResponse = who.call(http, "ApiKeyService/CreateApiKey", &q).await?;
    Ok(who.with_key(&made.secret))
}

/// Applies -train-here and -group to the console's settings.
pub async fn training(http: &Client, own: &Caller, c: &Config) -> Result<(), String> {
    if c.train_here.is_empty() && c.group == 0 {
        return Ok(());
    }
    let now: api::GetSettingsResponse = own
        .call(
            http,
            "SettingsService/GetSettings",
            &api::GetSettingsRequest::default(),
        )
        .await?;
    let mut q = api::UpdateTrainingRequest {
        train_here: now.training.is_some_and(|t| t.train_here),
        ..Default::default()
    };
    if !c.train_here.is_empty() {
        q.train_here = crate::config::truth(&c.train_here)
            .ok_or_else(|| format!("-train-here: {:?} isn't true or false", c.train_here))?;
    }
    if c.group > 0 {
        q.group_workers = Some(c.group as i32);
    }
    let _: api::UpdateTrainingResponse =
        own.call(http, "SettingsService/UpdateTraining", &q).await?;
    Ok(())
}

/// Makes team i with its admin and models, or finds them from an earlier
/// run.
pub async fn team(http: &Client, own: &Caller, c: &Config, i: usize) -> Result<Team, String> {
    let name = format!("Load {i}");
    let email = format!("admin{i}@load.test");
    // The team and its admin are made on the first run and reused after.
    // Failed sign-ins count against the address, so none are tried.
    let q = api::CreateTeamRequest { name: name.clone() };
    match own
        .call::<_, api::CreateTeamResponse>(http, "TeamService/CreateTeam", &q)
        .await
    {
        Ok(made) => {
            let q = api::CreateUserRequest {
                email: email.clone(),
                name: format!("{name} admin"),
                password: c.password.clone(),
                team_id: made.team.unwrap_or_default().id,
                access: Some(api::Access {
                    role: api::Role::Admin,
                    ..Default::default()
                }),
            };
            let _: api::CreateUserResponse = own.call(http, "UserService/CreateUser", &q).await?;
        }
        Err(e) if e.code == "already_exists" => {}
        Err(e) => return Err(e.into()),
    }
    let mut session = Caller::new(&c.server);
    let q = api::SignInRequest {
        email,
        password: c.password.clone(),
    };
    let _: api::SignInResponse = session.sign_in(http, "AuthService/SignIn", &q).await?;
    let app = key(http, &session, "load").await?;
    let have: api::ListModelsResponse = session
        .call(
            http,
            "ModelService/ListModels",
            &api::ListModelsRequest::default(),
        )
        .await?;
    let mut models = Vec::new();
    for kind in c.models.split(',').filter(|k| !k.is_empty()) {
        if let Some(m) = have.models.iter().find(|m| m.architecture == kind) {
            models.push(m.clone());
            continue;
        }
        let q = api::CreateModelRequest {
            name: format!("{name} {kind}"),
            architecture: kind.to_owned(),
            weights: weights(kind)?,
            ..Default::default()
        };
        let made: api::CreateModelResponse =
            session.call(http, "ModelService/CreateModel", &q).await?;
        models.push(made.model.unwrap_or_default());
    }
    Ok(Team {
        session,
        app,
        models,
    })
}

/// The file of an untaught model of a built-in kind: as much work to ask as
/// a taught one.
pub fn weights(kind: &str) -> Result<Vec<u8>, String> {
    let a = mimir_arch::registry::lookup(kind).ok_or_else(|| format!("no model type {kind:?}"))?;
    let spec = Spec {
        input_shape: a.input_shape.clone(),
        labels: a.labels.clone(),
        ..Spec::default()
    };
    let mut tape = Tape::new();
    let net = Net::fresh(&mut tape, a, &spec, &mut Rng::seed_from_u64(1));
    net.and_then(|n| n.save(&tape)?.write())
        .map_err(|e| format!("{kind}: {e}"))
}

/// Finds the language model from an earlier run, or uploads it, and asks it
/// once, which loads it. Gives its id and who may chat with it.
pub async fn language_model(
    http: &Client,
    own: &Caller,
    c: &Config,
) -> Result<(String, Caller), String> {
    let have: api::ListModelsResponse = own
        .call(
            http,
            "ModelService/ListModels",
            &api::ListModelsRequest::default(),
        )
        .await?;
    let id = match have.models.into_iter().rfind(|m| m.language.is_some()) {
        Some(m) => m.id,
        None => {
            let path = Path::new(&c.lm);
            let size = std::fs::metadata(path)
                .map_err(|e| format!("{}: {e}", c.lm))?
                .len();
            eprintln!("uploading {} ({} MB)", c.lm, size >> 20);
            let start = Instant::now();
            let q = api::CreateModelRequest {
                name: "Load chat".into(),
                architecture: "mim".into(),
                upload: own.upload(path).await?,
                ..Default::default()
            };
            let made: api::CreateModelResponse =
                own.call(http, "ModelService/CreateModel", &q).await?;
            eprintln!("uploaded in {}", spell(start.elapsed()));
            made.model.unwrap_or_default().id
        }
    };
    let app = key(http, own, "load chat").await?;
    let start = Instant::now();
    load::chat(&load::line(&app).await?, &id, "Hello", 1).await?;
    eprintln!(
        "language model loaded and answered in {}",
        spell(start.elapsed())
    );
    Ok((id, app))
}

/// A CSV of rows with 16 number columns, a category, and a class that
/// depends on them.
pub fn table(rows: usize) -> Vec<u8> {
    let mut r = Rand::new(Pcg::new(1, 2));
    let mut out = String::with_capacity(rows * 120);
    for j in 0..16 {
        out.push_str(&format!("f{j},"));
    }
    out.push_str("plan,kind\n");
    for _ in 0..rows {
        let mut sum = 0.0;
        for _ in 0..16 {
            let v = r.norm_float64();
            sum += v;
            out.push_str(&format!("{v:.3},"));
        }
        let (plan, more) = match r.int_n(3) {
            0 => ("free", 0.0),
            1 => ("team", 1.0),
            _ => ("business", 2.0),
        };
        let kind = if sum + more > 1.0 { "high" } else { "low" };
        out.push_str(&format!("{plan},{kind}\n"));
    }
    out.into_bytes()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn untaught_models_open_and_answer() {
        for kind in ["mnist-mlp", "mnist-cnn"] {
            let file = weights(kind).unwrap();
            let a = mimir_arch::registry::lookup(kind).unwrap();
            let spec = Spec {
                input_shape: a.input_shape.clone(),
                labels: a.labels.clone(),
                ..Spec::default()
            };
            let m = mimir_arch::module::open(a, &spec, &file).unwrap();
            assert_eq!(m.ask(&[0.5; 784]).unwrap().len(), 10);
        }
        assert_eq!(weights("nope").unwrap_err(), "no model type \"nope\"");
    }

    #[test]
    fn the_table_is_the_same_each_time() {
        let t = String::from_utf8(table(200)).unwrap();
        assert_eq!(t.lines().count(), 201);
        assert!(t.lines().all(|l| l.split(',').count() == 18));
        let high = t.lines().filter(|l| l.ends_with(",high")).count();
        assert!((60..140).contains(&high));
        assert_eq!(t.as_bytes(), table(200));
    }
}
