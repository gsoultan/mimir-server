//! STUB
use std::sync::Arc;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use mimir_runtime::Cancel;
use crate::asking::{Cells, Engine, Shelf};
use super::service::Visits;
pub struct ReadyForecast;
#[derive(Default)]
pub struct Histories;
impl Histories { pub async fn get(&self, _v: &Visits, _f: &tables::VisitForecast) -> Result<Arc<ReadyForecast>, String> { Err("stub".into()) } }
pub struct ForecastAsker { pub added: Vec<String>, pub ids: Vec<usize> }
impl ReadyForecast { pub fn asker(self: &Arc<Self>, _l: &str, _k: &[String], _m: &[(String, String)]) -> Result<ForecastAsker, String> { Err("stub".into()) } }
impl ForecastAsker { pub async fn ask<R: AsRef<[String]>>(&self, _e: &Engine, _s: &Shelf, _d: &AsyncPgDb, _r: &[R], _c: &Cancel) -> Vec<Cells> { Vec::new() } }
