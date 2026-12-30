//! Bulk indexing into Elasticsearch, with per-index counters of what was emitted, indexed and dropped.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use serde::Serialize;
use serde_json::{Value, json};
use tracing::{error, info, warn};

use crate::elasticsearch_helper::ElasticsearchClient;

pub const MAX_RETRY_ATTEMPTS: u32 = 5;
pub const BASE_BACKOFF_MILLIS: u64 = 1_000;
pub const MAX_BACKOFF_MILLIS: u64 = 16_000;
const MAX_OPERATIONS: usize = 5_000;
const MAX_SIZE_BYTES: usize = 5 * 1024 * 1024;

/// One line pair of a bulk request: the action and, for an index operation, the document.
#[derive(Clone, Debug)]
pub struct BulkOperation {
    pub index: String,
    action: String,
    source: Option<String>,
}

impl BulkOperation {
    /// Indexes `document` under `id` into `index`.
    pub fn index<T: Serialize>(index: &str, id: &str, document: &T) -> serde_json::Result<BulkOperation> {
        Ok(BulkOperation {
            index: index.to_owned(),
            action: json!({ "index": { "_index": index, "_id": id } }).to_string(),
            source: Some(serde_json::to_string(document)?),
        })
    }

    /// Deletes the document `id` from `index`.
    pub fn delete(index: &str, id: &str) -> BulkOperation {
        BulkOperation {
            index: index.to_owned(),
            action: json!({ "delete": { "_index": index, "_id": id } }).to_string(),
            source: None,
        }
    }

    fn size(&self) -> usize {
        self.action.len() + self.source.as_ref().map_or(0, String::len) + 2
    }

    pub(crate) fn write_to(&self, body: &mut String) {
        body.push_str(&self.action);
        body.push('\n');
        if let Some(source) = &self.source {
            body.push_str(source);
            body.push('\n');
        }
    }
}

/// Indexing counters for a single Elasticsearch index.
#[derive(Default)]
pub struct IndexingStats {
    pub emitted: AtomicU64,
    pub indexed: AtomicU64,
    pub failed: AtomicU64,
}

#[derive(Default)]
struct PendingBatch {
    operations: Vec<BulkOperation>,
    size: usize,
}

/// Drives bulk requests losslessly: documents are added through [`add`](Self::add), per-index counters record
/// what was emitted, indexed and dropped, transient failures are retried with backoff, and [`close`](Self::close)
/// drains everything before the caller decides what to do with the result. It is index-agnostic — it counts
/// whatever indices the documents name, and leaves the meaning of those indices to the caller.
///
/// Allows one request in flight per core: Elasticsearch indexes a bulk request to a single-shard index on one write
/// thread, so the number of requests in flight is the number of cores it can index on. A full set of requests in
/// flight blocks [`add`](Self::add), which keeps the build from outrunning Elasticsearch.
pub struct BulkIndexer {
    es_client: ElasticsearchClient,
    stats_by_index: Mutex<HashMap<String, Arc<IndexingStats>>>,
    pending: Mutex<PendingBatch>,
    sender: Mutex<Option<Sender<Vec<BulkOperation>>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
    closed: AtomicBool,
}

impl BulkIndexer {
    pub fn new(es_client: ElasticsearchClient) -> Arc<BulkIndexer> {
        let concurrency = std::thread::available_parallelism().map_or(4, |n| n.get());
        let (sender, receiver) = crossbeam_channel::bounded::<Vec<BulkOperation>>(0);
        let indexer = Arc::new(BulkIndexer {
            es_client,
            stats_by_index: Mutex::default(),
            pending: Mutex::default(),
            sender: Mutex::new(Some(sender)),
            workers: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        let workers = (0..concurrency)
            .map(|worker| {
                let indexer = indexer.clone();
                let receiver: Receiver<Vec<BulkOperation>> = receiver.clone();
                std::thread::Builder::new()
                    .name(format!("es-bulk-{worker}"))
                    .spawn(move || receiver.iter().for_each(|batch| indexer.send_with_retries(batch)))
                    .expect("spawn bulk worker")
            })
            .collect();
        *indexer.workers.lock().unwrap() = workers;
        indexer
    }

    /// Enqueues an operation, counting it as emitted against its index.
    pub fn add(&self, operation: BulkOperation) {
        self.stats_for(&operation.index).emitted.fetch_add(1, Ordering::Relaxed);
        let full = {
            let mut pending = self.pending.lock().unwrap();
            pending.size += operation.size();
            pending.operations.push(operation);
            (pending.operations.len() >= MAX_OPERATIONS || pending.size >= MAX_SIZE_BYTES)
                .then(|| std::mem::take(&mut *pending).operations)
        };
        if let Some(batch) = full {
            self.dispatch(batch);
        }
    }

    /// Charges one dropped document to its index.
    pub fn record_failure(&self, index: &str) {
        self.stats_for(index).failed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn stats_for(&self, index: &str) -> Arc<IndexingStats> {
        self.stats_by_index.lock().unwrap().entry(index.to_owned()).or_default().clone()
    }

    fn dispatch(&self, batch: Vec<BulkOperation>) {
        let sender = self.sender.lock().unwrap().clone();
        match sender {
            Some(sender) => {
                if let Err(rejected) = sender.send(batch) {
                    rejected.0.iter().for_each(|operation| self.record_failure(&operation.index));
                }
            }
            None => batch.iter().for_each(|operation| self.record_failure(&operation.index)),
        }
    }

    /// Drains all in-flight work and retries, then logs what was indexed per index.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let last = std::mem::take(&mut *self.pending.lock().unwrap()).operations;
        if !last.is_empty() {
            self.dispatch(last);
        }
        self.sender.lock().unwrap().take();
        for worker in std::mem::take(&mut *self.workers.lock().unwrap()) {
            let _ = worker.join();
        }
        self.log_summary();
    }

    fn log_summary(&self) {
        for (index, stats) in self.stats_by_index.lock().unwrap().iter() {
            let failed = stats.failed.load(Ordering::Relaxed);
            let line = format!(
                "Indexing finished for {index}: emitted={} indexed={} failed={failed}.",
                stats.emitted.load(Ordering::Relaxed),
                stats.indexed.load(Ordering::Relaxed)
            );
            if failed > 0 { warn!("{line}") } else { info!("{line}") }
        }
    }

    /// Sends a batch, then resends what failed transiently with exponential backoff, and charges what still fails
    /// after [`MAX_RETRY_ATTEMPTS`] — or fails for good — to its index.
    fn send_with_retries(&self, operations: Vec<BulkOperation>) {
        let mut pending = operations;
        for attempt in 0..=MAX_RETRY_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(backoff_millis(attempt)));
            }
            let mut body = String::with_capacity(pending.iter().map(BulkOperation::size).sum());
            pending.iter().for_each(|operation| operation.write_to(&mut body));
            match self.es_client.bulk(body) {
                Ok((status, response)) if (200..300).contains(&status) => {
                    let items = response["items"].as_array().cloned().unwrap_or_default();
                    pending = self.classify_and_count(pending, &items);
                    if pending.is_empty() {
                        if attempt > 0 {
                            info!("Bulk request recovered on retry attempt {attempt}.");
                        }
                        return;
                    }
                    warn!("Bulk request had {} retryable per-item failure(s); resubmitting with backoff.", pending.len());
                }
                Ok((status, _)) if is_retryable_status(status) => {
                    warn!("Bulk request failed transiently (HTTP {status}); retrying with backoff.");
                }
                Ok((status, response)) => {
                    error!("Bulk request failed non-retryably (HTTP {status}: {response}); counting {} op(s) as failed.", pending.len());
                    break;
                }
                Err(failure) => warn!("Bulk request failed transiently ({failure:#}); retrying with backoff."),
            }
        }
        if !pending.is_empty() {
            warn!("Bulk request exhausted retries; counting {} op(s) as failed.", pending.len());
            pending.iter().for_each(|operation| self.record_failure(&operation.index));
        }
    }

    /// Counts the items that were indexed or failed for good, and returns the operations to retry: those that
    /// failed with a retryable status or got no item back.
    fn classify_and_count(&self, operations: Vec<BulkOperation>, items: &[Value]) -> Vec<BulkOperation> {
        let mut retryable = Vec::new();
        for (i, operation) in operations.into_iter().enumerate() {
            let Some(item) = items.get(i).and_then(|item| item.as_object()?.values().next()) else {
                retryable.push(operation);
                continue;
            };
            let status = item["status"].as_u64().unwrap_or(0) as u16;
            match item.get("error") {
                None => {
                    self.stats_for(&operation.index).indexed.fetch_add(1, Ordering::Relaxed);
                }
                Some(_) if is_retryable_status(status) => retryable.push(operation),
                Some(error) => {
                    self.record_failure(&operation.index);
                    warn!("Failed to index id={} into {}: {}", item["_id"], operation.index, error["reason"]);
                }
            }
        }
        retryable
    }
}

/// Exponential backoff with jitter: half the capped delay plus a random share of the other half.
pub fn backoff_millis(attempt: u32) -> u64 {
    let capped = (BASE_BACKOFF_MILLIS << (attempt - 1)).min(MAX_BACKOFF_MILLIS);
    let half = capped / 2;
    half + rand::random_range(0..=half)
}

pub fn is_retryable_status(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}
