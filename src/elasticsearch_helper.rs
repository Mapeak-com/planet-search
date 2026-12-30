//! The Elasticsearch side of a build: the client, the indices a build writes and their settings, and the switch of
//! the aliases onto them once the build is done.
//!
//! Elasticsearch has no maintained blocking Rust client, so this talks to its REST API with `ureq` and `serde_json`;
//! [`ElasticsearchClient`] holds the handful of calls the build makes.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};

use crate::bulk_indexer::BulkIndexer;
use crate::container_index::ContainerIndex;
use crate::point_document_factory::PointDocumentFactory;
use crate::search_templates;
use crate::street_index::StreetIndex;

// Doubled-only: folding a single vav/yod would merge real homographs. "\\u" reaches ES as the literal Lucene escape.
const HEBREW_VAV: &str = "ו";
const HEBREW_YOD: &str = "י";
const HEBREW_DOUBLED_VAV_PATTERN: &str = "\\u05D5\\u05D5";
const HEBREW_DOUBLED_YOD_PATTERN: &str = "\\u05D9\\u05D9";
const NIQQUD_PATTERN: &str = "[\\u05B0-\\u05C7]";
const APOSTROPHES_PATTERN: &str = "[\\u0027\\u2018\\u2019\\u02BC]";
const DASHES_PATTERN: &str = "[\\u002D\\u05BE\\u2010-\\u2015\\u2212]";
const COMMON_CHAR_FILTERS: [&str; 5] =
    ["dashes_to_space", "hebrew_niqqud", "hebrew_matres_vav", "hebrew_matres_yod", "latin_apostrophes"];

/// Everything the profile needs to index documents during a run.
pub struct ElasticRunContext {
    pub es_client: ElasticsearchClient,
    pub points_index_alias: String,
    pub bbox_index_alias: String,
    pub points_index_target: String,
    pub bbox_index_target: String,
    pub supported_languages: Vec<String>,
    pub bulk_listener: Arc<BulkIndexer>,
    pub container_index: Arc<ContainerIndex>,
    pub street_index: StreetIndex,
    pub document_factory: Arc<PointDocumentFactory>,
}

/// The few REST calls a build makes, over one connection pool.
#[derive(Clone)]
pub struct ElasticsearchClient {
    address: String,
    agent: ureq::Agent,
}

impl ElasticsearchClient {
    pub fn new(address: &str) -> ElasticsearchClient {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(300)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        ElasticsearchClient { address: address.trim_end_matches('/').to_owned(), agent }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.address, path.trim_start_matches('/'))
    }

    /// Sends a request and returns its status and JSON body (`Null` when it has none).
    fn send(&self, method: &str, path: &str, body: Option<String>, content_type: &str) -> anyhow::Result<(u16, Value)> {
        let url = self.url(path);
        let mut response = match (method, body) {
            ("GET", _) => self.agent.get(&url).call(),
            ("HEAD", _) => self.agent.head(&url).call(),
            ("DELETE", _) => self.agent.delete(&url).call(),
            ("POST", body) => self.agent.post(&url).content_type(content_type).send(body.unwrap_or_default()),
            ("PUT", body) => self.agent.put(&url).content_type(content_type).send(body.unwrap_or_default()),
            _ => bail!("unsupported method {method}"),
        }
        .with_context(|| format!("{method} {url}"))?;
        let status = response.status().as_u16();
        let text = if method == "HEAD" { String::new() } else { response.body_mut().with_config().limit(u64::MAX).read_to_string()? };
        let value = if text.is_empty() { Value::Null } else { serde_json::from_str(&text)? };
        Ok((status, value))
    }

    /// Sends a request that must succeed, and returns its JSON body.
    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let (status, value) = self.send(method, path, body.map(Value::to_string), "application/json")?;
        if !(200..300).contains(&status) {
            bail!("Elasticsearch answered {status} to {method} {path}: {value}");
        }
        Ok(value)
    }

    pub fn index_exists(&self, index: &str) -> anyhow::Result<bool> {
        Ok(self.send("HEAD", index, None, "application/json")?.0 == 200)
    }

    pub fn delete_index(&self, index: &str) -> anyhow::Result<()> {
        self.request("DELETE", index, None).map(|_| ())
    }

    pub fn create_index(&self, index: &str, body: &Value) -> anyhow::Result<()> {
        self.request("PUT", index, Some(body)).map(|_| ())
    }

    pub fn alias_exists(&self, alias: &str) -> anyhow::Result<bool> {
        Ok(self.send("HEAD", &format!("_alias/{alias}"), None, "application/json")?.0 == 200)
    }

    /// The indices an alias points at.
    pub fn alias_indices(&self, alias: &str) -> anyhow::Result<Vec<String>> {
        let value = self.request("GET", &format!("_alias/{alias}"), None)?;
        Ok(value.as_object().map(|indices| indices.keys().cloned().collect()).unwrap_or_default())
    }

    pub fn update_aliases(&self, actions: Value) -> anyhow::Result<()> {
        self.request("POST", "_aliases", Some(&json!({ "actions": actions }))).map(|_| ())
    }

    pub fn refresh(&self, indices: &[&str]) -> anyhow::Result<()> {
        self.request("POST", &format!("{}/_refresh", indices.join(",")), None).map(|_| ())
    }

    pub fn put_mustache_script(&self, id: &str, source: &str) -> anyhow::Result<()> {
        let body = json!({ "script": { "lang": "mustache", "source": source } });
        self.request("PUT", &format!("_scripts/{id}"), Some(&body)).map(|_| ())
    }

    /// Sends a bulk request body and returns the HTTP status and the response.
    pub fn bulk(&self, body: String) -> anyhow::Result<(u16, Value)> {
        self.send("POST", "_bulk", Some(body), "application/x-ndjson")
    }

    pub fn search(&self, index: &str, query: &str, body: &Value) -> anyhow::Result<Value> {
        self.request("POST", &format!("{index}/_search?{query}"), Some(body))
    }

    /// Runs a stored search template against `index`, and returns the hits.
    pub fn search_template(&self, index: &str, template_id: &str, params: &Value) -> anyhow::Result<Vec<Value>> {
        let response =
            self.request("POST", &format!("{index}/_search/template"), Some(&json!({ "id": template_id, "params": params })))?;
        Ok(response["hits"]["hits"].as_array().cloned().unwrap_or_default())
    }

    pub fn scroll(&self, scroll_id: &str, keep_alive: &str) -> anyhow::Result<Value> {
        self.request("POST", "_search/scroll", Some(&json!({ "scroll": keep_alive, "scroll_id": scroll_id })))
    }

    pub fn clear_scroll(&self, scroll_id: &str) -> anyhow::Result<()> {
        self.request("DELETE", "_search/scroll", Some(&json!({ "scroll_id": scroll_id }))).map(|_| ())
    }
}

/// The languages of the index, i.e. the supported languages and the "default" one, which holds the unsuffixed name
/// of a feature.
pub fn all_languages(supported_languages: &[String]) -> Vec<String> {
    std::iter::once("default".to_owned()).chain(supported_languages.iter().cloned()).collect()
}

/// The settings every index of a build shares. An index here is written once, by the build that creates it, and is
/// only queried after the alias is switched onto it — so it never needs Elasticsearch to refresh it on a timer.
/// Turning that off keeps a bulk load of tens of millions of documents from paying for a segment flush every
/// second; [`finalize_run`] asks for the one refresh that matters, right before the switch.
fn common_settings(analysis: Value) -> Value {
    json!({ "refresh_interval": "-1", "number_of_replicas": "0", "analysis": analysis })
}

/// The char filters, normalizer and analyzer that are shared by all the indices. The Hebrew char filters are
/// applied to every language and not only to Hebrew fields: they only touch Hebrew characters, so they are a no-op
/// for Latin, Cyrillic and Arabic text, while making sure a Hebrew name is normalized the same way no matter which
/// language field it ended up in.
fn common_analysis() -> Value {
    let pattern_replace = |pattern: &str, replacement: &str| {
        json!({ "type": "pattern_replace", "pattern": pattern, "replacement": replacement })
    };
    json!({
        "char_filter": {
            "dashes_to_space": pattern_replace(DASHES_PATTERN, " "),
            "hebrew_niqqud": pattern_replace(NIQQUD_PATTERN, ""),
            "hebrew_matres_vav": pattern_replace(HEBREW_DOUBLED_VAV_PATTERN, HEBREW_VAV),
            "hebrew_matres_yod": pattern_replace(HEBREW_DOUBLED_YOD_PATTERN, HEBREW_YOD),
            "latin_apostrophes": pattern_replace(APOSTROPHES_PATTERN, ""),
        },
        "normalizer": {
            "universal_normalizer": {
                "type": "custom", "char_filter": COMMON_CHAR_FILTERS, "filter": ["asciifolding", "lowercase"]
            }
        },
        "analyzer": {
            "universal_analyzer": {
                "type": "custom", "char_filter": COMMON_CHAR_FILTERS, "tokenizer": "standard",
                "filter": ["asciifolding", "lowercase"]
            }
        }
    })
}

/// A searchable name field: analyzed text, with a normalized keyword and, when `prefix`, an edge n-gram subfield.
fn name_field(prefix: bool) -> Value {
    let mut fields = json!({ "keyword": { "type": "keyword", "normalizer": "universal_normalizer" } });
    if prefix {
        fields["prefix"] =
            json!({ "type": "text", "analyzer": "prefix_index_analyzer", "search_analyzer": "prefix_search_analyzer" });
    }
    json!({ "type": "text", "analyzer": "universal_analyzer", "fields": fields })
}

pub fn create_points_index(
    es_client: &ElasticsearchClient,
    index_alias: &str,
    supported_languages: &[String],
) -> anyhow::Result<String> {
    let target_index = target_index_name(index_alias, es_client)?;
    if es_client.index_exists(&target_index)? {
        es_client.delete_index(&target_index)?;
    }
    let mut analysis = common_analysis();
    analysis["filter"] = json!({ "edge_ngram_1_15": { "type": "edge_ngram", "min_gram": 1, "max_gram": 15 } });
    analysis["analyzer"]["prefix_index_analyzer"] = json!({
        "type": "custom", "char_filter": COMMON_CHAR_FILTERS, "tokenizer": "standard",
        "filter": ["asciifolding", "lowercase", "edge_ngram_1_15"]
    });
    analysis["analyzer"]["prefix_search_analyzer"] = json!({
        "type": "custom", "char_filter": COMMON_CHAR_FILTERS, "tokenizer": "standard",
        "filter": ["asciifolding", "lowercase"]
    });
    let mut properties = serde_json::Map::new();
    for language in all_languages(supported_languages) {
        properties.insert(format!("name.{language}"), name_field(true));
        properties.insert(format!("alt_names.{language}"), name_field(true));
        properties.insert(format!("poiParentNames.{language}"), json!({ "type": "text", "analyzer": "universal_analyzer" }));
        properties.insert(format!("poiContainer.{language}"), json!({ "type": "keyword" }));
        properties.insert(format!("poiCountry.{language}"), json!({ "type": "keyword" }));
    }
    properties.insert("location".into(), json!({ "type": "geo_point" }));
    properties.insert("poiProminence".into(), json!({ "type": "float" }));
    properties.insert("population".into(), json!({ "type": "integer" }));
    properties.insert("poiAreaNormalized".into(), json!({ "type": "float", "index": false }));
    properties.insert("intermittent".into(), json!({ "type": "boolean", "index": false }));
    es_client.create_index(
        &target_index,
        &json!({ "settings": common_settings(analysis), "mappings": { "properties": properties } }),
    )?;
    Ok(target_index)
}

pub fn create_bbox_index(
    es_client: &ElasticsearchClient,
    index_alias: &str,
    supported_languages: &[String],
) -> anyhow::Result<String> {
    let target_index = target_index_name(index_alias, es_client)?;
    if es_client.index_exists(&target_index)? {
        es_client.delete_index(&target_index)?;
    }
    let mut properties = serde_json::Map::new();
    for language in all_languages(supported_languages) {
        properties.insert(format!("name.{language}"), name_field(false));
    }
    properties.insert("bbox".into(), json!({ "type": "geo_shape" }));
    properties.insert("area".into(), json!({ "type": "float" }));
    properties.insert("center".into(), json!({ "type": "geo_point" }));
    properties.insert("adminLevel".into(), json!({ "type": "integer" }));
    es_client.create_index(
        &target_index,
        &json!({ "settings": common_settings(common_analysis()), "mappings": { "properties": properties } }),
    )?;
    Ok(target_index)
}

/// The index of the two a build alternates between that the alias does not point at.
fn target_index_name(index_alias: &str, es_client: &ElasticsearchClient) -> anyhow::Result<String> {
    let live_indices = if es_client.alias_exists(index_alias)? { es_client.alias_indices(index_alias)? } else { Vec::new() };
    Ok(choose_target_index(index_alias, &live_indices))
}

/// `{alias}2` when the alias points at `{alias}1`, otherwise `{alias}1`.
fn choose_target_index(index_alias: &str, live_indices: &[String]) -> String {
    let first = format!("{index_alias}1");
    if live_indices.contains(&first) { format!("{index_alias}2") } else { first }
}

pub fn switch_alias(es_client: &ElasticsearchClient, index_alias: &str, target_index: &str) -> anyhow::Result<()> {
    let mut actions = Vec::new();
    if es_client.alias_exists(index_alias)? {
        actions.push(json!({ "remove": { "index": "*", "alias": index_alias } }));
    }
    actions.push(json!({ "add": { "index": target_index, "alias": index_alias } }));
    es_client.update_aliases(Value::Array(actions))
}

pub fn init_run(
    es_client: ElasticsearchClient,
    bulk_indexer: Arc<BulkIndexer>,
    points_index_alias: &str,
    bbox_index_alias: &str,
    supported_languages: Vec<String>,
    container_index: Arc<ContainerIndex>,
) -> anyhow::Result<ElasticRunContext> {
    let points_index_target = create_points_index(&es_client, points_index_alias, &supported_languages)?;
    let bbox_index_target = create_bbox_index(&es_client, bbox_index_alias, &supported_languages)?;
    let document_factory = Arc::new(PointDocumentFactory::new(supported_languages.clone(), container_index.clone()));
    let street_index = StreetIndex::new(bulk_indexer.clone(), points_index_target.clone(), document_factory.clone());
    Ok(ElasticRunContext {
        es_client,
        points_index_alias: points_index_alias.to_owned(),
        bbox_index_alias: bbox_index_alias.to_owned(),
        points_index_target,
        bbox_index_target,
        supported_languages,
        bulk_listener: bulk_indexer,
        container_index,
        street_index,
        document_factory,
    })
}

/// Points the aliases at the indices of this run and stores the search templates that query them, so that the
/// query side always runs the queries that were built for the live index.
pub fn finalize_run(context: &ElasticRunContext) -> anyhow::Result<()> {
    context.bulk_listener.close();
    context.street_index.delete_replaced(&context.es_client)?;
    context.es_client.refresh(&[&context.points_index_target, &context.bbox_index_target])?;
    search_templates::register(&context.es_client, &all_languages(&context.supported_languages))?;
    switch_alias(&context.es_client, &context.points_index_alias, &context.points_index_target)?;
    switch_alias(&context.es_client, &context.bbox_index_alias, &context.bbox_index_target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_build_writes_the_first_index() {
        assert_eq!(choose_target_index("test-index", &[]), "test-index1");
    }

    #[test]
    fn a_build_writes_the_index_the_alias_does_not_point_at() {
        assert_eq!(choose_target_index("test-index", &["test-index1".to_owned()]), "test-index2");
        assert_eq!(choose_target_index("test-index", &["test-index2".to_owned()]), "test-index1");
    }

    #[test]
    fn every_language_has_its_name_fields() {
        let languages = all_languages(&["en".to_owned(), "es".to_owned()]);
        assert_eq!(languages, vec!["default", "en", "es"]);
        assert_eq!(name_field(true)["fields"]["prefix"]["analyzer"], "prefix_index_analyzer");
        assert!(name_field(false)["fields"].get("prefix").is_none());
    }
}
