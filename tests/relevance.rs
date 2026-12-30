//! Scores the search of a running site against the gold cases. It shares the cases and what makes a case pass with
//! the end to end test, and only searches differently: through the search API of the site, and not against an index
//! it built itself.
//!
//! It calls a live site, so it is ignored by default; run it with
//! `RELEVANCE_ENDPOINT=https://mapeak.com cargo test --test relevance -- --ignored --nocapture`.

mod common;

use std::time::{Duration, Instant};

use serde_json::Value;

use common::{Case, Hit};

const DEFAULT_ENDPOINT: &str = "https://mapeak.com";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ATTEMPTS: u32 = 3;
const RETRY_BACKOFF: Duration = Duration::from_secs(2);
const DEFAULT_ZOOM: i32 = 12;
const TARGET_LINK_ZOOM: i32 = 15;
/// The site puts one zoom level more in its URL than the one it searches with.
const URL_ZOOM_OFFSET: i32 = 1;

/// A hit and the source the site returns next to it, which its POI links need.
struct ApiHit {
    hit: Hit,
    source: String,
}

fn encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>().replace('+', "%20")
}

fn zoom(case: &Case) -> i32 {
    case.zoom.unwrap_or(DEFAULT_ZOOM)
}

fn search_url(endpoint: &str, case: &Case) -> String {
    let mut url = format!("{endpoint}/api/search/{}?language={}", encode(&case.search_term), encode(&case.ui_language));
    if let Some((lat, lng)) = case.center() {
        url += &format!("&lat={lat}&lng={lng}&zoom={}", zoom(case));
    }
    if case.is_prefix() {
        url += "&prefix=true";
    }
    url
}

fn map_link(endpoint: &str, lat: f64, lng: f64, zoom: i32) -> String {
    format!("{endpoint}/map/{}/{lat:.5}/{lng:.5}", zoom + URL_ZOOM_OFFSET)
}

/// Links to look at a failing case in the browser: where it searched, where it expected to find something, the API
/// call itself and the entities it did find. The site takes the search term from its own search box, so the map
/// links only put the map where the search ran.
fn links(endpoint: &str, case: &Case, hits: &[ApiHit]) -> String {
    let mut links = String::new();
    if let Some((lat, lng)) = case.center() {
        links += &format!("\n    searched at: {}", map_link(endpoint, lat, lng, zoom(case)));
    }
    links += &format!(
        "\n    expected at: {}",
        map_link(endpoint, case.expected_target[0], case.expected_target[1], TARGET_LINK_ZOOM)
    );
    links += &format!("\n    api:         {}", search_url(endpoint, case));
    for (i, api_hit) in hits.iter().take(case.top_n).enumerate() {
        links += if i == 0 { "\n    top hits:    " } else { "\n                 " };
        links += &format!(
            "{endpoint}/poi/{}/{}?language={} - \"{}\"",
            api_hit.source,
            api_hit.hit.id.as_deref().unwrap_or_default(),
            encode(&case.ui_language),
            api_hit.hit.title
        );
    }
    links
}

/// Fetches a URL, retrying a transient failure with a growing pause.
fn get_with_retry(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut last = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        match agent.get(url).header("User-Agent", "planet-search-relevance/1.0").call() {
            Ok(mut response) if matches!(response.status().as_u16(), 429 | 502 | 503 | 504) => {
                last = format!("HTTP {} for {url}", response.status());
                let _ = response.body_mut().read_to_string();
            }
            Ok(mut response) if response.status().is_success() => {
                return response.body_mut().read_to_string().map_err(|e| e.to_string());
            }
            Ok(response) => return Err(format!("HTTP {} for {url}", response.status())),
            Err(error) => last = error.to_string(),
        }
        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(RETRY_BACKOFF * attempt);
        }
    }
    Err(last)
}

fn search(agent: &ureq::Agent, endpoint: &str, case: &Case) -> Result<Vec<ApiHit>, String> {
    let body = get_with_retry(agent, &search_url(endpoint, case))?;
    let hits: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let hits = hits.as_array().ok_or("expected a JSON array of hits")?;
    Ok(hits
        .iter()
        .map(|hit| {
            let (mut lat, mut lng) = (
                hit["location"]["lat"].as_f64().unwrap_or(f64::NAN),
                hit["location"]["lng"].as_f64().unwrap_or(f64::NAN),
            );
            if lat.abs() > 90.0 || lng.abs() > 180.0 {
                (lat, lng) = (f64::NAN, f64::NAN);
            }
            let title = hit["title"].as_str().or_else(|| hit["displayName"].as_str()).unwrap_or_default();
            ApiHit {
                hit: Hit { id: hit["id"].as_str().map(str::to_owned), title: title.to_owned(), lat, lng },
                source: hit["source"].as_str().unwrap_or("OSM").to_owned(),
            }
        })
        .collect())
}

/// Everything a failure needs is printed as it happens, so that a run can be debugged while the rest of the cases
/// are still going.
#[test]
#[ignore = "calls a live site"]
fn search_relevance() {
    let endpoint = std::env::var("RELEVANCE_ENDPOINT").unwrap_or_else(|_| DEFAULT_ENDPOINT.to_owned());
    let endpoint = endpoint.trim_end_matches('/');
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).build().into();
    let cases = common::load("search-relevance-cases.json");
    let mut failures = Vec::new();
    for (done, case) in cases.iter().enumerate() {
        let started = Instant::now();
        let failure = match search(&agent, endpoint, case) {
            Ok(hits) => {
                let plain: Vec<Hit> = hits.iter().map(|api_hit| api_hit.hit.clone()).collect();
                common::failure(case, &plain).map(|failure| format!("{failure}{}", links(endpoint, case, &hits)))
            }
            Err(error) => Some(format!("{}: {error}", case.label())),
        };
        println!(
            "[{:3}/{}] {} {:5.1}s  {}{}",
            done + 1,
            cases.len(),
            if failure.is_none() { "PASS" } else { "FAIL" },
            started.elapsed().as_secs_f64(),
            case.label(),
            failure.as_ref().map(|failure| format!("\n{failure}")).unwrap_or_default()
        );
        failures.extend(failure);
    }
    common::assert_no_failures("relevance cases", &failures);
}
