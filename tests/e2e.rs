//! Builds a real index out of a real OSM extract, and then searches it with the search templates, to make sure that
//! what the profile indexed can actually be found by the queries the query side runs.
//!
//! It needs Elasticsearch, at `ES_ADDRESS` (default `http://localhost:9200`), so it is ignored by default; run it with
//! `cargo test --release --test e2e -- --ignored`. The index is built once, by the first test that needs it.
//!
//! What it runs on can be changed with environment variables, for example to score the queries against North
//! America, where most of the relevance cases are: `AREA=north-america SEARCH_CASES=search-relevance-cases.json
//! CONTAINER_CASES=` (the container cases are Israeli, so skip them).

mod common;

use std::path::Path;
use std::sync::Once;

use planet_search::elasticsearch_helper::ElasticsearchClient;
use planet_search::search_templates;
use planetiler_core::config::arguments::Arguments;
use serde_json::{Value, json};

use common::Hit;

const POINTS_ALIAS: &str = "points";
const BBOX_ALIAS: &str = "bbox";

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn es_address() -> String {
    setting("ES_ADDRESS", "http://localhost:9200")
}

/// Builds the index twice, so the second build tags points with the containers of the first.
///
/// The extract is downloaded only when it is not there yet: with the file in place, Planetiler does not contact
/// Geofabrik at all, so the CI, which downloads it beforehand, does not fail when Geofabrik can't be reached.
fn build_index() {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let area = setting("AREA", "israel-and-palestine");
        let external = format!("{}/tests/resources/external.geojson", env!("CARGO_MANIFEST_DIR"));
        let arguments = vec![
            format!("--area={area}"),
            format!("--external-file-path={external}"),
            format!("--es-address={}", es_address()),
            format!("--es-points-index-alias={POINTS_ALIAS}"),
            format!("--es-bbox-index-alias={BBOX_ALIAS}"),
        ];
        let mut first = arguments.clone();
        if !Path::new("data").join("sources").join(format!("{area}.osm.pbf")).exists() {
            first.push("--download".to_owned());
        }
        planet_search::run(Arguments::from_args(&first)).expect("first build");
        planet_search::run(Arguments::from_args(&arguments)).expect("second build");
    });
}

fn client() -> ElasticsearchClient {
    build_index();
    ElasticsearchClient::new(&es_address())
}

fn search_points(params: Value) -> Vec<Value> {
    client()
        .search_template(POINTS_ALIAS, search_templates::POINTS_SEARCH, &params)
        .expect("search")
        .into_iter()
        .map(|mut hit| hit["_source"].take())
        .collect()
}

fn has_parent_names(point: &Value) -> bool {
    point["poiParentNames"].as_object().is_some_and(|names| !names.is_empty())
}

/// A place that OSM maps in several ways must still be a single searchable result. Each city below has more than
/// one representation in this extract — a polygon plus a place node (עפולה, נס ציונה, גן יבנה, נצרת), or two
/// relations sharing a wikidata (ירושלים: an admin boundary and a multipolygon, both `Q1218`). Running the real
/// search query and finding more than one place with the exact name means the dedup regressed.
#[test]
#[ignore = "needs Elasticsearch"]
fn places_are_not_duplicated() {
    let mut failures = Vec::new();
    for city in ["עפולה", "נס ציונה", "גן יבנה", "נצרת", "ירושלים"] {
        let exact_places = search_points(json!({ "searchTerm": city }))
            .iter()
            .filter(|point| point["poiIcon"] == "icon-home")
            .filter(|point| point["name"].as_object().is_some_and(|names| names.values().any(|name| name == city)))
            .count();
        match exact_places {
            0 => failures.push(format!("  {city}: the search returned no place with this exact name")),
            1 => {}
            n => failures.push(format!(
                "  {city}: the search returned {n} places with this exact name (a second representation of the same place was indexed)"
            )),
        }
    }
    common::assert_no_failures("places were duplicated or missing", &failures);
}

/// The second build tags every point with the places that contain it. Points for cities deep inside the country
/// must come back with their containers, which proves the enrichment ran and did not break indexing.
#[test]
#[ignore = "needs Elasticsearch"]
fn points_are_enriched_with_containers() {
    let mut failures = Vec::new();
    for term in ["חיפה", "תל אביב", "ירושלים"] {
        match search_points(json!({ "searchTerm": term })).first() {
            None => failures.push(format!("  {term}: no hit at all")),
            Some(point) if !has_parent_names(point) => failures.push(format!(
                "  {term}: no containers attached (parentNames={}, container={}, country={})",
                point["poiParentNames"], point["poiContainer"], point["poiCountry"]
            )),
            Some(_) => {}
        }
    }
    common::assert_no_failures("points were not enriched with containers", &failures);
}

/// The `place` parameter scopes a search to points whose containers include that place — the single query behind a
/// "point, place" search. A point must survive a filter on one of its own containers and be dropped by a filter on
/// a place that contains nothing.
#[test]
#[ignore = "needs Elasticsearch"]
fn place_filter_scopes_to_containers() {
    let term = "חיפה";
    let unscoped = search_points(json!({ "searchTerm": term }));
    let container = unscoped
        .first()
        .filter(|point| has_parent_names(point))
        .and_then(|point| point["poiParentNames"].as_object()?.values().find_map(|names| names[0].as_str().map(str::to_owned)))
        .unwrap_or_else(|| panic!("cannot check the place filter: \"{term}\" returned no enriched point"));

    let mut failures = Vec::new();
    if search_points(json!({ "searchTerm": term, "place": container })).is_empty() {
        failures.push(format!("  place=\"{container}\" (a real container of {term}) returned nothing"));
    }
    let scoped_to_nowhere = search_points(json!({ "searchTerm": term, "place": "לא-מקום-שקיים" }));
    if !scoped_to_nowhere.is_empty() {
        failures.push(format!("  place=\"לא-מקום-שקיים\" (contains nothing) still returned {} hit(s)", scoped_to_nowhere.len()));
    }
    common::assert_no_failures("place filter checks", &failures);
}

/// A point should find the place that contains it, also when the polygon of that place is a self intersecting one,
/// which Elasticsearch refuses to index as is.
#[test]
#[ignore = "needs Elasticsearch"]
fn every_point_has_a_container() {
    let resource = setting("CONTAINER_CASES", "search-container-cases.json");
    if resource.is_empty() {
        return;
    }
    let path = format!("{}/tests/resources/{resource}", env!("CARGO_MANIFEST_DIR"));
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect(&path);
    let client = client();
    let mut failures = Vec::new();
    for case in cases {
        let shape = json!({ "type": "Point", "coordinates": [case["lng"], case["lat"]] });
        let hits = client.search_template(BBOX_ALIAS, search_templates::BBOX_CONTAINS, &json!({ "shape": shape })).expect("search");
        let containers: Vec<&str> = hits.iter().filter_map(|hit| hit["_source"]["name"]["he"].as_str()).collect();
        let expected = case["expectedContainer"].as_str().unwrap_or_default();
        if !containers.contains(&expected) {
            failures.push(format!(
                "{}: expected the container \"{expected}\", got {}",
                case["id"],
                if containers.is_empty() { "no container at all".to_owned() } else { format!("{containers:?}") }
            ));
        }
    }
    common::assert_no_failures("container cases", &failures);
}

/// Searches the index that was just built, one case at a time, reporting every case that failed.
#[test]
#[ignore = "needs Elasticsearch"]
fn every_case_is_found() {
    let client = client();
    let mut failures = Vec::new();
    for case in common::load(&setting("SEARCH_CASES", "search-sanity-cases.json")) {
        let mut params = json!({ "searchTerm": case.search_term });
        if case.is_prefix() {
            params["prefix"] = json!(true);
        }
        if let Some((lat, lng)) = case.center() {
            params["hasCenter"] = json!(true);
            params["lat"] = json!(lat);
            params["lng"] = json!(lng);
            params["zoom"] = json!(case.zoom.unwrap_or(12));
        }
        let template = case.template.as_deref().unwrap_or(search_templates::POINTS_SEARCH);
        let hits: Vec<Hit> = client
            .search_template(POINTS_ALIAS, template, &params)
            .expect("search")
            .iter()
            .map(|hit| {
                let source = &hit["_source"];
                let title = source["name"][&case.ui_language].as_str().or_else(|| source["name"]["default"].as_str());
                Hit {
                    id: hit["_id"].as_str().map(str::to_owned),
                    title: title.unwrap_or_default().to_owned(),
                    lat: source["location"][1].as_f64().unwrap_or(f64::NAN),
                    lng: source["location"][0].as_f64().unwrap_or(f64::NAN),
                }
            })
            .collect();
        match common::failure(&case, &hits) {
            Some(failure) => {
                println!("FAIL {}", case.label());
                failures.push(failure);
            }
            None => println!("PASS {}", case.label()),
        }
    }
    common::assert_no_failures("search cases", &failures);
}
