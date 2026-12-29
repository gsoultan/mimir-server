// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which model a call means: language, embedding, re-ranking and speech
//! models are asked by their id or by the name apps send, as internal/api
//! has it.

use std::rc::Rc;
use std::time::Duration;

use kakarot::{Code, Error, Result};
use mimir_arch::registry::{output, Architecture};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::{EMBEDDINGS, RELEVANCE, TRANSCRIPT};
use super::{reaches, Asks};
use crate::accounts::service::valid_id;
use crate::asking::Shelved;
use crate::auth::Principal;
use crate::models::proto::api_name;
use crate::models::service::{invalid, not_found};
use crate::models::store;

/// How long a team's list of models is used before it is read again.
pub(super) const KEEP: Duration = Duration::from_secs(2);

/// The kind of a model that comes with the server; a person's own kind
/// neither writes nor searches.
fn built_in(m: &tables::MlModel) -> Option<&'static Architecture> {
    mimir_arch::lookup(&m.architecture)
}

fn answers(m: &tables::MlModel, want: &str) -> bool {
    built_in(m).is_some_and(|a| a.answers == want)
}

/// Whether a model writes text. Go's `isLanguage`.
pub fn is_language(m: &tables::MlModel) -> bool {
    answers(m, output::WRITTEN)
}

/// Whether a model is made to embed texts. Go's `isEmbedding`.
pub fn is_embedding(m: &tables::MlModel) -> bool {
    answers(m, EMBEDDINGS)
}

/// Whether a model puts passages in order. Go's `isReranker`.
pub fn is_reranker(m: &tables::MlModel) -> bool {
    answers(m, RELEVANCE)
}

fn embeds(m: &tables::MlModel) -> bool {
    is_embedding(m) || is_language(m)
}

/// The refusal of a server that leaves models to its workers, of models
/// only a console runs.
fn only_here(what: &str) -> Error {
    Error::new(
        Code::UNAVAILABLE,
        format!("{what} run on the console itself, and this server leaves running models to workers. Start it as standalone to use them."),
    )
}

/// What a model must be for one of these calls, and how its absence and
/// its twins are told.
struct Wanted<'a> {
    is: fn(&tables::MlModel) -> bool,
    none: &'a str,
    several: &'a str,
}

impl Asks {
    /// The models of a team.
    async fn of_team(&self, db: &AsyncPgDb, team: &str) -> Result<Rc<Vec<tables::MlModel>>> {
        let read = self.teams.get(team, async || store::models(db, team).await);
        read.await
    }

    /// The models of the caller's team that they may use and `is` fits.
    async fn usable(
        &self,
        p: &Principal,
        is: fn(&tables::MlModel) -> bool,
    ) -> Result<Vec<tables::MlModel>> {
        let db = self.db().await?;
        let all = self.of_team(&db, p.team()).await?;
        let mine = all.iter().filter(|m| is(m) && reaches(p, m));
        Ok(mine.cloned().collect())
    }

    /// The one model wanted that apps call `name`.
    async fn by_api_name(
        &self,
        p: &Principal,
        name: &str,
        wanted: Wanted<'_>,
    ) -> Result<Rc<Shelved>> {
        let db = self.db().await?;
        let all = self.of_team(&db, p.team()).await?;
        let fits =
            |m: &&tables::MlModel| (wanted.is)(m) && reaches(p, m) && api_name(&m.name) == name;
        let mut found = all.iter().filter(fits);
        let Some(m) = found.next() else {
            return Err(Error::new(Code::NOT_FOUND, wanted.none));
        };
        if found.next().is_some() {
            return Err(invalid(&format!(
                "Several {} are called {name}; send the model's id instead.",
                wanted.several
            )));
        }
        let again = self.shelf.get(&db, &m.id).await?;
        again.ok_or_else(|| not_found(&m.id))
    }

    /// Go's `LanguageModel`: the language model with this id or API name,
    /// for a caller who may ask it.
    pub async fn language_model(&self, p: &Principal, reference: &str) -> Result<Rc<Shelved>> {
        let m = if valid_id(reference) {
            self.model(&self.db().await?, p, reference).await?
        } else {
            let none =
                format!("There's no language model called {reference} that this key may use.");
            let wanted = Wanted {
                is: is_language,
                none: &none,
                several: "models",
            };
            self.by_api_name(p, reference, wanted).await?
        };
        if !is_language(&m.row) {
            let name = &m.row.name;
            return Err(invalid(&format!(
                "{name} isn't a language model: ask it with Predict."
            )));
        }
        // Workers don't take language models, so they run here even when
        // the placement says otherwise.
        if !self.engine().local() {
            return Err(only_here("Language models"));
        }
        Ok(m)
    }

    /// Go's `LanguageModels`: the language models the caller may ask.
    pub async fn language_models(&self, p: &Principal) -> Result<Vec<tables::MlModel>> {
        self.usable(p, is_language).await
    }

    /// Go's `SearchModels`: the embedding models and re-rankers the caller
    /// may use.
    pub async fn search_models(&self, p: &Principal) -> Result<Vec<tables::MlModel>> {
        self.usable(p, |m| is_embedding(m) || is_reranker(m)).await
    }

    /// Go's `searchModel`: the model `reference`, an id or the name apps
    /// send, among those the caller may use that `is` fits.
    async fn search_model(
        &self,
        p: &Principal,
        reference: &str,
        is: fn(&tables::MlModel) -> bool,
        what: &str,
    ) -> Result<Rc<Shelved>> {
        let m = if valid_id(reference) {
            self.model(&self.db().await?, p, reference).await?
        } else {
            let none = format!("There's no model called {reference} that this key may use for this; it must be {what}.");
            let wanted = Wanted {
                is,
                none: &none,
                several: "models",
            };
            self.by_api_name(p, reference, wanted).await?
        };
        if !is(&m.row) {
            return Err(invalid(&format!("{} isn't {what}.", m.row.name)));
        }
        if !self.engine().local() {
            return Err(only_here("Models that search documents"));
        }
        Ok(m)
    }

    /// Go's `EmbeddingModel`: a model that makes embeddings, which is an
    /// embedding model or a language model.
    pub async fn embedding_model(&self, p: &Principal, reference: &str) -> Result<Rc<Shelved>> {
        let what = "an embedding model or a language model";
        self.search_model(p, reference, embeds, what).await
    }

    /// Go's `RerankModel`: a model that puts passages in order.
    pub async fn rerank_model(&self, p: &Principal, reference: &str) -> Result<Rc<Shelved>> {
        let what = "a search re-ranker";
        self.search_model(p, reference, is_reranker, what).await
    }

    /// Go's `SpeechModel` but for its admission, which
    /// [`listen`](Asks::listen) does: the speech to text model with this id
    /// or API name.
    pub async fn speech_model(&self, p: &Principal, reference: &str) -> Result<Rc<Shelved>> {
        if !valid_id(reference) {
            let none = format!(
                "There's no speech to text model called {reference} that this key may use."
            );
            let wanted = Wanted {
                is: |m| answers(m, TRANSCRIPT),
                none: &none,
                several: "speech to text models",
            };
            let m = self.by_api_name(p, reference, wanted).await?;
            return self.speech_model_with_id(p, &m.row.id).await;
        }
        self.speech_model_with_id(p, reference).await
    }

    pub(super) async fn speech_model_with_id(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<Rc<Shelved>> {
        self.media_model(p, id, TRANSCRIPT).await
    }

    /// Go's `mediaModel` but for its admission: a model that answers with
    /// `want`, and why not otherwise.
    pub(crate) async fn media_model(
        &self,
        p: &Principal,
        id: &str,
        want: &str,
    ) -> Result<Rc<Shelved>> {
        let m = self.model(&self.db().await?, p, id).await?;
        self.check_media(&m.row, want)?;
        Ok(m)
    }

    /// Go's `checkMedia`: why a model can't be asked here for what `want`
    /// says, if it can't.
    pub(crate) fn check_media(&self, m: &tables::MlModel, want: &str) -> Result<()> {
        let Some(a) = built_in(m).filter(|a| a.answers == want) else {
            let what = if want == TRANSCRIPT {
                "a speech to text model"
            } else {
                "a photo search model"
            };
            return Err(invalid(&format!("{} isn't {what}.", m.name)));
        };
        if !self.engine().local() {
            return Err(only_here(&format!("{} models", a.title)));
        }
        Ok(())
    }
}
