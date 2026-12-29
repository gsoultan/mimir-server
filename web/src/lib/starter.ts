// The starting project for a model written in Rust and run on a worker.

export const workerKit = "mimir-worker";
const workerRepo = "https://github.com/gsoultan/mimir-server";

// mainRs is the starting src/main.rs for an architecture called name, on
// the server at server. rust/crates/mimir-worker/examples/starter.rs is
// this text for my-model, so that it is known to compile.
export function mainRs(name: string, server: string, what: string) {
  return `use mimir_worker::{About, Predict, Prediction, Run, Train, TrainTask, Trained, Worker};

/// Answers ${what}.
struct MyModel;

impl Predict for MyModel {
    /// What load makes of a model's file, kept for the questions after it.
    type Loaded = Vec<u8>;

    /// weights is what train returned, or the file you uploaded.
    fn load(&self, _about: &About, weights: Vec<u8>) -> Result<Vec<u8>, String> {
        Ok(weights)
    }

    /// Answers one example. input is what people send, as numbers.
    fn predict(
        &self,
        _model: &Vec<u8>,
        _about: &About,
        _input: &[f32],
    ) -> Result<Prediction, String> {
        // Return one score per label in about.labels as probabilities, or
        // plain numbers as output.
        Err("predict: not written yet".to_owned())
    }
}

/// Teaches it from the Teach page. Delete this, and the trains line below,
/// if you upload weights you trained elsewhere instead.
impl Train for MyModel {
    fn train(&self, _task: &TrainTask, _run: &Run) -> Result<Trained, String> {
        // task.csv is the table, and task.target names the column to
        // learn. Call run.progress after each pass so the page can show it.
        Err("train: not written yet".to_owned())
    }
}

fn main() -> Result<(), String> {
    let token = std::env::var("MIMIR_WORKER_TOKEN").unwrap_or_default();
    Worker::new("${server}", &token)
        .predicts("${name}", MyModel)
        .trains("${name}", MyModel)
        .run()
}
`;
}

// setup is the commands that start the project in a new folder.
export function setup(name: string) {
  return `cargo new ${name} && cd ${name}
cargo add ${workerKit} --git ${workerRepo}`;
}
