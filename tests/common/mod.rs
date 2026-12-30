#![allow(dead_code)]

//! The search cases both search tests are driven by: a search term and the place it is expected to find, i.e. a
//! target coordinate, a radius around it and how deep in the results to look for it. The end to end test runs them
//! against an index it builds and the search templates, and the relevance test runs them against the search API of
//! a running site, so they only share the cases themselves and what makes a case pass.

use std::sync::LazyLock;

use planetiler_core::geo::geo_utils::meters_between;
use regex::Regex;
use serde::Deserialize;

/// `prefix` is whether the search is an autocomplete one, and `template` which search template to use (the end to
/// end test only); both are optional.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Case {
    pub id: String,
    pub search_term: String,
    pub ui_language: String,
    pub center: Option<Vec<f64>>,
    pub zoom: Option<i32>,
    pub prefix: Option<bool>,
    pub template: Option<String>,
    pub expected_target: Vec<f64>,
    pub radius_meters: f64,
    pub top_n: usize,
    pub expected_ids: Option<Vec<String>>,
    pub expected_exact_name: Option<String>,
}

impl Case {
    pub fn center(&self) -> Option<(f64, f64)> {
        self.center.as_ref().filter(|center| center.len() >= 2).map(|center| (center[0], center[1]))
    }

    pub fn is_prefix(&self) -> bool {
        self.prefix == Some(true)
    }

    pub fn label(&self) -> String {
        format!("{} · {} ({})", self.id, self.search_term, self.ui_language)
    }
}

/// A search result, whatever it was searched with.
#[derive(Clone, Debug)]
pub struct Hit {
    pub id: Option<String>,
    pub title: String,
    pub lat: f64,
    pub lng: f64,
}

static OSM_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(OSM_)?(node|way|relation)_\d+$").unwrap());

/// Reads the cases of a file under `tests/resources`, refusing one that could never pass or fail meaningfully.
pub fn load(resource: &str) -> Vec<Case> {
    let path = format!("{}/tests/resources/{resource}", env!("CARGO_MANIFEST_DIR"));
    let cases: Vec<Case> = serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect(&path);
    for case in &cases {
        let valid_ids = case
            .expected_ids
            .as_ref()
            .is_none_or(|ids| !ids.is_empty() && ids.iter().all(|id| OSM_ID.is_match(id)));
        let valid_exact_name = case.expected_exact_name.as_ref().is_none_or(|name| !name.trim().is_empty());
        let valid =
            case.expected_target.len() >= 2 && case.top_n >= 1 && case.radius_meters > 0.0 && valid_ids && valid_exact_name;
        assert!(valid, "invalid search case: {}", case.id);
    }
    cases
}

/// A case passes on exactly one criterion: when `expected_ids` is set, a top hit must be one of those entities;
/// otherwise, when `expected_exact_name` is set, a top hit must carry exactly that name within the radius; otherwise
/// a top hit must be within the radius of the expected target. Returns `None` when it passes, and what was found
/// instead when it does not.
pub fn failure(case: &Case, hits: &[Hit]) -> Option<String> {
    let top = &hits[..case.top_n.min(hits.len())];
    if passes(case, top) {
        return None;
    }
    let closest = top
        .iter()
        .map(|hit| (distance(case, hit), hit))
        .filter(|(distance, _)| !distance.is_nan())
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let found = closest.map_or_else(|| "nothing".to_owned(), |(distance, hit)| format!("\"{}\" at {distance:.0} m", hit.title));
    Some(format!(
        "{}: \"{}\" ({}) - no {} in the top {}, the closest was {found}",
        case.id,
        case.search_term,
        case.ui_language,
        expectation(case),
        case.top_n
    ))
}

fn passes(case: &Case, top: &[Hit]) -> bool {
    if let Some(expected_ids) = &case.expected_ids {
        return top.iter().any(|hit| {
            hit.id.as_deref().is_some_and(|id| expected_ids.iter().any(|expected| normalize_osm_id(expected) == normalize_osm_id(id)))
        });
    }
    if let Some(name) = &case.expected_exact_name {
        return top.iter().any(|hit| &hit.title == name && within_radius(case, hit));
    }
    top.iter().any(|hit| within_radius(case, hit))
}

fn distance(case: &Case, hit: &Hit) -> f64 {
    meters_between(hit.lng, hit.lat, case.expected_target[1], case.expected_target[0])
}

fn within_radius(case: &Case, hit: &Hit) -> bool {
    let distance = distance(case, hit);
    !distance.is_nan() && distance <= case.radius_meters
}

fn expectation(case: &Case) -> String {
    if let Some(ids) = &case.expected_ids {
        return format!("expected entity {ids:?}");
    }
    if let Some(name) = &case.expected_exact_name {
        return format!("\"{name}\" within {:.0} m", case.radius_meters);
    }
    format!("hit within {:.0} m", case.radius_meters)
}

fn normalize_osm_id(id: &str) -> &str {
    id.strip_prefix("OSM_").unwrap_or(id)
}

/// Fails the test with every failure, once all cases ran, so that a run reports each case that failed.
pub fn assert_no_failures(what: &str, failures: &[String]) {
    assert!(failures.is_empty(), "{} {what} failed:\n{}", failures.len(), failures.join("\n"));
}
