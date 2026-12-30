//! The search queries that the query side runs against the indices this repo builds. They are stored in
//! Elasticsearch as mustache search templates, so that the query and the index it assumes are built, versioned and
//! tested together here, and the caller only needs to send the search parameters.
//!
//! The template files are the queries themselves, with the relevance tuning constants written into them, and they
//! use two kinds of placeholders:
//! - `[[#languages]]...[[lang]]...[[/languages]]` is expanded here, when the template is rendered, into one clause
//!   per supported language.
//! - `{{...}}` is left as is, and is expanded by Elasticsearch on every search with the parameters the caller sends.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::elasticsearch_helper::ElasticsearchClient;

pub const POINTS_SEARCH: &str = "points_search";
pub const POINTS_SEARCH_EXACT: &str = "points_search_exact";
pub const BBOX_CONTAINER: &str = "bbox_container";
pub const BBOX_CONTAINS: &str = "bbox_contains";

/// Every template, with its source as built into the binary.
const ALL: [(&str, &str); 4] = [
    (POINTS_SEARCH, include_str!("../resources/search-templates/points_search.json")),
    (POINTS_SEARCH_EXACT, include_str!("../resources/search-templates/points_search_exact.json")),
    (BBOX_CONTAINER, include_str!("../resources/search-templates/bbox_container.json")),
    (BBOX_CONTAINS, include_str!("../resources/search-templates/bbox_contains.json")),
];

static LANGUAGES_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\[\[#languages\]\](.*?)\[\[/languages\]\]").unwrap());

/// Stores every search template in Elasticsearch, so that they are swapped together with the index they were built
/// for.
pub fn register(es_client: &ElasticsearchClient, all_languages: &[String]) -> anyhow::Result<()> {
    for (template_id, _) in ALL {
        es_client.put_mustache_script(template_id, &render(template_id, all_languages))?;
    }
    Ok(())
}

/// Reads a template and repeats every `[[#languages]]` block once per language, joined by a comma, so that a block
/// turns into a JSON list of per language clauses.
pub fn render(template_id: &str, all_languages: &[String]) -> String {
    let (_, source) = ALL
        .iter()
        .find(|(id, _)| *id == template_id)
        .unwrap_or_else(|| panic!("Missing search template: {template_id}"));
    LANGUAGES_BLOCK
        .replace_all(source, |captures: &Captures<'_>| {
            all_languages.iter().map(|language| captures[1].replace("[[lang]]", language)).collect::<Vec<_>>().join(",")
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_renders_to_json_without_language_placeholders() {
        let languages = vec!["default".to_owned(), "en".to_owned(), "he".to_owned()];
        for (template_id, _) in ALL {
            let rendered = render(template_id, &languages);
            assert!(!rendered.contains("[[lang]]") && !rendered.contains("[[#languages]]"), "{template_id}");
        }
    }
}
