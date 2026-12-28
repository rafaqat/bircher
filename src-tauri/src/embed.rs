//! The search model: it gives each text of the search index a vector, and each query a vector
//! (docs/architecture.md, "Search"). Its server stays in memory between calls and ends when a recording
//! starts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::domain::*;
use crate::error::{Error, Result};
use crate::jobs::{JobHandler, Steps};
use crate::llm::Llm;
use crate::lock;
use crate::models::ModelStore;
use crate::scheduler::Scheduler;
use crate::search::{self, Vector, VECTOR_DIMS};
use crate::store::Store;
use crate::warm::WarmServer;

/// The model card of Qwen3-Embedding gives this instruction for a search. A query has it, a text of a
/// meeting has none. An instruction with the word "meeting" found fewer lines in the measurement.
const QUERY_INSTRUCTION: &str =
    "Given a web search query, retrieve relevant passages that answer the query";

/// The model reads the start of a longer text. About 500 tokens: a quarter of the context of the server.
const MAX_TEXT_CHARS: usize = 2000;

/// The texts of one request to the model.
const BATCH: usize = 32;

pub struct Embedder {
    llm: Llm,
    models: Arc<ModelStore>,
    server: WarmServer,
}

impl Embedder {
    /// The server of the model ends when it had no call for `idle`.
    pub fn new(
        llm: Llm,
        models: Arc<ModelStore>,
        scheduler: Arc<Scheduler>,
        idle: Duration,
    ) -> Embedder {
        Embedder {
            llm,
            models,
            server: WarmServer::new(scheduler, idle),
        }
    }

    /// The model and the form of the vectors that this embedder makes, or `None` when the model is not on
    /// this Mac. Vectors with another name cannot be compared with these.
    pub fn model(&self) -> Option<String> {
        let usable = self.models.usable()?;
        let spec = self.models.spec();
        Some(format!(
            "{}@{}/{}/{VECTOR_DIMS}i8",
            spec.id, usable.revision, spec.quantisation
        ))
    }

    /// The vector of each text, in the order of `texts`. `None` for a text that the model gave no usable
    /// embedding for. `Interrupted` while a recording runs.
    pub fn vectors(&self, texts: &[String]) -> Result<Vec<Option<Vector>>> {
        let inputs: Vec<String> = texts
            .iter()
            .map(|text| text.chars().take(MAX_TEXT_CHARS).collect())
            .collect();
        let embeddings = self.embed(&inputs)?;
        Ok(embeddings.iter().map(|e| Vector::of(e)).collect())
    }

    /// The vector of a search query. `Interrupted` while a recording runs.
    pub fn query_vector(&self, query: &str) -> Result<Vector> {
        let query: String = query.chars().take(MAX_TEXT_CHARS).collect();
        let input = format!("Instruct: {QUERY_INSTRUCTION}\nQuery:{query}");
        let embeddings = self.embed(&[input])?;
        embeddings
            .first()
            .and_then(|e| Vector::of(e))
            .ok_or_else(|| Error::Model("the search model gave no vector for the query".into()))
    }

    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let start = || {
            let model = self.models.usable().ok_or_else(|| {
                Error::Model(
                    "the search model is not on this Mac. Download it in \"Search model\".".into(),
                )
            })?;
            self.llm.embedding_session(&model.files[0])
        };
        // One call at a time: a query waits for the batch of a job that runs.
        self.server.call(start, |session| session.embed(inputs))
    }

    /// Ends the server and frees its memory. A call that runs ends first. The next call starts a server.
    pub fn release(&self) {
        self.server.release();
    }
}

/// The work of the job kind `embed`: each text of the meeting in the search index gets its vector.
pub struct Indexer {
    pub store: Arc<Mutex<Store>>,
    pub embedder: Arc<Embedder>,
}

impl JobHandler for Indexer {
    fn run(&self, job: &Job, steps: &Steps<'_>) -> Result<()> {
        let model = self.embedder.model().ok_or_else(|| {
            Error::Model(
                "the search model is not on this Mac. Download it in \"Search model\".".into(),
            )
        })?;
        {
            let mut store = lock(&self.store);
            store.use_vector_model(&model)?;
            search::refresh(&mut store)?;
        }
        loop {
            let (batch, (done, of)) = {
                let store = lock(&self.store);
                (
                    store.texts_without_vector(&job.meeting_id, BATCH)?,
                    store.vector_counts(&job.meeting_id)?,
                )
            };
            steps.progress(JobProgress { done, of })?;
            if batch.is_empty() {
                return Ok(());
            }
            let texts: Vec<String> = batch.iter().map(|(_, text)| text.clone()).collect();
            // A text with no vector would come back in the next batch, without end.
            let vectors = self
                .embedder
                .vectors(&texts)?
                .into_iter()
                .zip(&batch)
                .map(|(vector, (row, _))| Some((*row, vector?.bytes())))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| Error::Model("the search model gave no vector for a text".into()))?;
            lock(&self.store).set_vectors(&vectors)?;
        }
    }
}
