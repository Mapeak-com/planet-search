//! An in-memory spatial index of container polygons, queried point-by-point to find the places that enclose each
//! POI. Built once and then queried concurrently from the Planetiler worker threads.
//!
//! The containers are the same documents the build writes to the bbox index, so there is no separate store: a
//! build [`load`](ContainerIndex::load)s them from the live bbox alias, which — until this build swaps its own bbox
//! index in at the end — still points at the previous build's containers. Containers change rarely, so that
//! one-build lag is by design; a first-ever build finds no alias and tags nothing.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use geo::indexed::IntervalTreeMultiPolygon;
use geo::orient::{Direction, Orient};
use geo::{BoundingRect, Contains};
use geo_types::{Geometry, MultiPolygon, Point};
use indexmap::{IndexMap, IndexSet};
use planetiler_core::geo::geo_utils::meters_between;
use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};
use serde_json::{Value, json};
use tracing::{error, info, warn};

use crate::bbox_document::BBoxDocument;
use crate::elasticsearch_helper::ElasticsearchClient;
use crate::place_helper::PlaceRank;
use crate::point_document::PointDocument;

const SCROLL_KEEPALIVE: &str = "2m";
const SCROLL_SIZE: usize = 2000;

/// Two same-place polygons whose centres are within this distance are treated as one even when neither encloses
/// the other (their differently-shaped outlines still describe the same settlement).
const NEAR_METERS: f64 = 10_000.0;
/// Degrees to grow the point's query box so it never misses a candidate whose centre is within [`NEAR_METERS`] —
/// deliberately over-estimated (uses a short ~80 km/° so the box is a little large; actual distance is then checked
/// in metres).
const NEAR_ENVELOPE_DEGREES: f64 = NEAR_METERS / 80_000.0;

pub const COUNTRY_ADMIN_LEVEL: i32 = 2;

/// A place a point can fall inside — an admin boundary, a settlement polygon, a park. Carries only what point
/// enrichment needs: the localized names, the admin level (2 == country, 0 when the container is not an admin
/// boundary), the area in m² (used to pick the tightest container), and a polygon for the containment test.
#[derive(Clone, Debug)]
pub struct ContainerRecord {
    pub names: HashMap<String, String>,
    pub admin_level: i32,
    pub area: f64,
    pub geometry: MultiPolygon<f64>,
    /// The container's wikidata id, if any; used to match a place feature to its polygon.
    pub wikidata: Option<String>,
    /// How strongly this polygon represents its place ([`PlaceRank::None`] when it is not a place at all).
    pub rank: PlaceRank,
    /// OSM element id; breaks ties between same-ranked polygons and excludes self-containment.
    pub id: i64,
    /// The polygon's centre; used for the "same place if centres are close" test.
    pub center_lng: f64,
    pub center_lat: f64,
}

impl ContainerRecord {
    pub fn is_country(&self) -> bool {
        self.admin_level == COUNTRY_ADMIN_LEVEL
    }

    /// Whether this is a place polygon representing the same place as the given feature.
    pub fn is_same_place_as(&self, other_names: &IndexSet<String>, other_wikidata: Option<&str>) -> bool {
        if self.rank == PlaceRank::None {
            return false;
        }
        if other_wikidata.is_some() && other_wikidata == self.wikidata.as_deref() {
            return true;
        }
        self.names.values().any(|name| other_names.contains(name))
    }

    /// Whether this polygon outranks a feature of the given rank and id (ties: lower id).
    pub fn better_than(&self, other_rank: PlaceRank, other_id: i64) -> bool {
        self.rank > other_rank || (self.rank == other_rank && self.id < other_id)
    }
}

/// A container with its polygon indexed for point-in-polygon queries. The index counts a winding number, so the
/// polygon is oriented first — shells counter-clockwise, holes clockwise — or a point in a hole that winds like its
/// shell would count as inside.
struct Entry {
    record: ContainerRecord,
    prepared: IntervalTreeMultiPolygon<f64>,
}

/// The built tree, over the containers it holds.
struct Contents {
    tree: RTree<GeomWithData<Rectangle<[f64; 2]>, usize>>,
    entries: Vec<Entry>,
}

impl Contents {
    fn build(records: Vec<ContainerRecord>) -> Contents {
        let entries: Vec<Entry> = records
            .into_iter()
            .map(|record| Entry { prepared: IntervalTreeMultiPolygon::new(&record.geometry.orient(Direction::Default)), record })
            .collect();
        let rectangles = entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                let rect = entry.record.geometry.bounding_rect()?;
                Some(GeomWithData::new(Rectangle::from_corners(rect.min().into(), rect.max().into()), i))
            })
            .collect();
        Contents { tree: RTree::bulk_load(rectangles), entries }
    }

    /// The entries whose bounding box intersects the box of `degrees` around the point.
    fn query(&self, lng: f64, lat: f64, degrees: f64) -> impl Iterator<Item = &Entry> {
        let envelope = AABB::from_corners([lng - degrees, lat - degrees], [lng + degrees, lat + degrees]);
        self.tree.locate_in_envelope_intersecting(envelope).map(|hit| &self.entries[hit.data])
    }
}

pub struct ContainerIndex {
    contents: OnceLock<Contents>,
    loading: Mutex<Option<JoinHandle<Vec<ContainerRecord>>>>,
}

impl ContainerIndex {
    #[cfg(test)]
    pub fn new(records: Vec<ContainerRecord>) -> ContainerIndex {
        ContainerIndex { contents: OnceLock::from(Contents::build(records)), loading: Mutex::new(None) }
    }

    /// Starts loading the previous build's containers from the bbox alias and returns at once; no alias yet yields
    /// an empty index.
    ///
    /// Loading takes about a minute on the planet, and nothing queries the containers before Planetiler's second
    /// pass, so the load runs alongside the first pass and a query waits for it only if it is still running.
    pub fn load(es_client: ElasticsearchClient, bbox_alias: String) -> ContainerIndex {
        let loading = std::thread::Builder::new()
            .name("container-index".into())
            .spawn(move || fetch(&es_client, &bbox_alias))
            .expect("spawn container loader");
        ContainerIndex { contents: OnceLock::new(), loading: Mutex::new(Some(loading)) }
    }

    fn contents(&self) -> &Contents {
        self.contents.get_or_init(|| {
            let loading = self.loading.lock().unwrap().take();
            Contents::build(loading.and_then(|handle| handle.join().ok()).unwrap_or_default())
        })
    }

    /// Whether a better-ranked polygon of the same place (shared name or wikidata) already carries this point —
    /// because it either encloses the point or has its centre within [`NEAR_METERS`] of it. Uses the previous
    /// build's polygons, so a brand-new place polygon starts deduping one build later.
    pub fn covered_by_better_place(
        &self,
        lat: f64,
        lng: f64,
        names: &IndexSet<String>,
        wikidata: Option<&str>,
        rank: PlaceRank,
        id: i64,
    ) -> bool {
        let point = Point::new(lng, lat);
        self.contents().query(lng, lat, NEAR_ENVELOPE_DEGREES).any(|entry| {
            let record = &entry.record;
            record.is_same_place_as(names, wikidata)
                && record.better_than(rank, id)
                && (entry.prepared.contains(&point)
                    || meters_between(lng, lat, record.center_lng, record.center_lat) <= NEAR_METERS)
        })
    }

    /// The name of the tightest enclosing container that is not a country, or `None` when the coordinate falls in
    /// none — the container [`enrich`](Self::enrich) picks for a non-place point, and the name it puts in
    /// `poiContainer`, but without enrichment's cost: no names are collected into per-language maps, and a
    /// candidate wider than the tightest one found so far is dropped before its polygon is tested at all.
    ///
    /// This exists for the street merge, which runs on every named road way and needs a street's settlement only
    /// to tell same-named streets in different towns apart.
    pub fn tightest_container_name(&self, lat: f64, lng: f64) -> Option<String> {
        let point = Point::new(lng, lat);
        let mut tightest: Option<&ContainerRecord> = None;
        for entry in self.contents().query(lng, lat, 0.0) {
            let record = &entry.record;
            if record.is_country() || tightest.is_some_and(|tightest| record.area >= tightest.area) {
                continue;
            }
            if entry.prepared.contains(&point) {
                tightest = Some(record);
            }
        }
        tightest.and_then(|record| record.names.get("default").cloned())
    }

    /// The containers that enclose the given coordinate, in no particular order.
    fn containing(&self, lat: f64, lng: f64) -> Vec<&ContainerRecord> {
        let point = Point::new(lng, lat);
        self.contents()
            .query(lng, lat, 0.0)
            .filter(|entry| entry.prepared.contains(&point))
            .map(|entry| &entry.record)
            .collect()
    }

    /// Tags the point with the places it falls inside: the union of their names (for "point, place" search), plus
    /// the tightest enclosing place and the country (for display). A place point skips a container that carries
    /// its own name in a shared language: a place node commonly sits in a polygon of the same name, and using it
    /// as the container would display "X, X", so a wider place wins instead.
    pub fn enrich(&self, point_document: &mut PointDocument, is_place: bool) {
        let Some([lng, lat]) = point_document.location else {
            return;
        };
        let matches = self.containing(lat, lng);
        if matches.is_empty() {
            return;
        }
        let mut country: Option<&ContainerRecord> = None;
        let mut container: Option<&ContainerRecord> = None;
        let mut names: IndexMap<String, IndexSet<String>> = IndexMap::new();
        for found in matches {
            for (language, name) in &found.names {
                names.entry(language.clone()).or_default().insert(name.clone());
            }
            if found.is_country() {
                if country.is_none_or(|country| found.area < country.area) {
                    country = Some(found);
                }
            } else if !(is_place && shares_name(point_document, found))
                && container.is_none_or(|container| found.area < container.area)
            {
                container = Some(found);
            }
        }
        point_document.poi_parent_names =
            Some(names.into_iter().map(|(language, set)| (language, set.into_iter().collect())).collect());
        if let Some(country) = country {
            point_document.poi_country = Some(country.names.clone());
        }
        if let Some(container) = container {
            point_document.poi_container = Some(container.names.clone());
        }
    }
}

/// Whether the container carries the same name as the point in any shared language.
fn shares_name(point_document: &PointDocument, container: &ContainerRecord) -> bool {
    point_document.name.iter().any(|(language, name)| container.names.get(language) == Some(name))
}

fn fetch(es_client: &ElasticsearchClient, bbox_alias: &str) -> Vec<ContainerRecord> {
    match es_client.alias_exists(bbox_alias) {
        Ok(false) => {
            info!("Container index: no '{bbox_alias}' index yet — this build tags no points");
            Vec::new()
        }
        Ok(true) => match scroll(es_client, bbox_alias) {
            Ok(records) => {
                info!("Container index: loaded {} containers from '{bbox_alias}'", records.len());
                records
            }
            Err(failure) => {
                error!("Container index: failed to load containers from '{bbox_alias}': {failure:#}");
                Vec::new()
            }
        },
        Err(failure) => {
            error!("Container index: failed to load containers from '{bbox_alias}': {failure:#}");
            Vec::new()
        }
    }
}

fn scroll(es_client: &ElasticsearchClient, bbox_alias: &str) -> anyhow::Result<Vec<ContainerRecord>> {
    let mut records = Vec::new();
    let query = format!("scroll={SCROLL_KEEPALIVE}");
    let mut response =
        es_client.search(bbox_alias, &query, &json!({ "size": SCROLL_SIZE, "query": { "match_all": {} } }))?;
    let mut scroll_id = response["_scroll_id"].as_str().unwrap_or_default().to_owned();
    let result = (|| -> anyhow::Result<()> {
        loop {
            let hits = response["hits"]["hits"].as_array().cloned().unwrap_or_default();
            if hits.is_empty() {
                return Ok(());
            }
            records.extend(hits.into_iter().filter_map(|mut hit| to_record(hit["_source"].take())));
            response = es_client.scroll(&scroll_id, SCROLL_KEEPALIVE)?;
            scroll_id = response["_scroll_id"].as_str().unwrap_or_default().to_owned();
        }
    })();
    let _ = es_client.clear_scroll(&scroll_id);
    result.map(|_| records)
}

fn to_record(source: Value) -> Option<ContainerRecord> {
    let document: BBoxDocument = match serde_json::from_value(source) {
        Ok(document) => document,
        Err(failure) => {
            warn!("Skipping an unreadable container: {failure}");
            return None;
        }
    };
    if document.name.is_empty() {
        return None;
    }
    let geometry = match document.bbox_geometry()? {
        Geometry::Polygon(polygon) => MultiPolygon::new(vec![polygon]),
        Geometry::MultiPolygon(multi_polygon) => multi_polygon,
        _ => return None,
    };
    if geometry.0.is_empty() {
        return None;
    }
    Some(ContainerRecord {
        names: document.name,
        admin_level: document.admin_level,
        area: document.area,
        geometry,
        wikidata: document.wikidata,
        rank: PlaceRank::from_ordinal(document.place_rank as i64),
        id: document.id,
        center_lng: document.center.first().copied().unwrap_or(0.0),
        center_lat: document.center.get(1).copied().unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::{Area, Centroid, Rect};

    fn square(min_lon: f64, min_lat: f64, max_lon: f64, max_lat: f64) -> MultiPolygon<f64> {
        MultiPolygon::new(vec![Rect::new((min_lon, min_lat), (max_lon, max_lat)).to_polygon()])
    }

    fn names(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn set(values: &[&str]) -> IndexSet<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn record(admin_level: i32, rank: PlaceRank, id: i64, wikidata: Option<&str>, names: HashMap<String, String>, geometry: MultiPolygon<f64>) -> ContainerRecord {
        let center = geometry.centroid().unwrap();
        ContainerRecord {
            names,
            admin_level,
            area: geometry.unsigned_area(),
            geometry,
            wikidata: wikidata.map(str::to_owned),
            rank,
            id,
            center_lng: center.x(),
            center_lat: center.y(),
        }
    }

    fn place(rank: PlaceRank, id: i64, wikidata: Option<&str>, names: HashMap<String, String>, geometry: MultiPolygon<f64>) -> ContainerRecord {
        record(0, rank, id, wikidata, names, geometry)
    }

    fn non_place(id: i64, names: HashMap<String, String>, geometry: MultiPolygon<f64>) -> ContainerRecord {
        record(0, PlaceRank::None, id, None, names, geometry)
    }

    fn country(id: i64, names: HashMap<String, String>, geometry: MultiPolygon<f64>) -> ContainerRecord {
        record(COUNTRY_ADMIN_LEVEL, PlaceRank::None, id, None, names, geometry)
    }

    #[test]
    fn node_yields_to_an_enclosing_place_polygon_sharing_the_name() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q111"), names(&[("he", "נצרת")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(index.covered_by_better_place(0.05, 0.05, &set(&["נצרת"]), Some("Q430"), PlaceRank::Node, 278477461));
    }

    #[test]
    fn node_yields_to_an_enclosing_place_polygon_sharing_the_wikidata() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q1"), names(&[("he", "שם אחר")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(index.covered_by_better_place(0.05, 0.05, &set(&["X"]), Some("Q1"), PlaceRank::Node, 2));
    }

    #[test]
    fn feature_is_not_yielded_to_a_non_place_polygon() {
        let index = ContainerIndex::new(vec![non_place(1, names(&[("he", "נצרת")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(!index.covered_by_better_place(0.05, 0.05, &set(&["נצרת"]), Some("Q430"), PlaceRank::Node, 2));
    }

    #[test]
    fn feature_is_not_yielded_when_far_away_and_not_enclosed() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q1"), names(&[("he", "נצרת")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(!index.covered_by_better_place(50.0, 50.0, &set(&["נצרת"]), Some("Q1"), PlaceRank::Node, 2));
    }

    #[test]
    fn feature_is_not_yielded_when_neither_name_nor_wikidata_match() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q1"), names(&[("he", "נצרת")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(!index.covered_by_better_place(0.05, 0.05, &set(&["תל אביב"]), Some("Q2"), PlaceRank::Node, 2));
    }

    #[test]
    fn plain_polygon_yields_to_a_nearby_residential_polygon_it_does_not_enclose() {
        let residential = place(PlaceRank::ResidentialWay, 82991026, Some("Q168162"), names(&[("he", "נס ציונה")]), square(34.79, 31.925, 34.81, 31.94));
        assert!(!residential.geometry.contains(&Point::new(34.795, 31.9229)));
        let index = ContainerIndex::new(vec![residential]);
        assert!(index.covered_by_better_place(31.9229, 34.795, &set(&["נס ציונה"]), None, PlaceRank::Plain, 38283881));
    }

    #[test]
    fn same_named_place_farther_than_a_few_km_is_kept() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q1"), names(&[("he", "עין X")]), square(0.0, 0.0, 0.02, 0.02))]);
        assert!(!index.covered_by_better_place(0.11, 0.01, &set(&["עין X"]), Some("Q2"), PlaceRank::Plain, 2));
    }

    #[test]
    fn polygon_is_not_yielded_to_a_weaker_polygon() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 1, Some("Q1"), names(&[("he", "X")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(!index.covered_by_better_place(0.05, 0.05, &set(&["X"]), Some("Q1"), PlaceRank::ResidentialWay, 2));
    }

    #[test]
    fn same_rank_is_broken_by_the_lower_id() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 100, Some("Q1"), names(&[("he", "X")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(index.covered_by_better_place(0.05, 0.05, &set(&["X"]), Some("Q1"), PlaceRank::Plain, 200));
        assert!(!index.covered_by_better_place(0.05, 0.05, &set(&["X"]), Some("Q1"), PlaceRank::Plain, 50));
    }

    #[test]
    fn tightest_container_name_is_the_smallest_enclosing_container() {
        let index = ContainerIndex::new(vec![
            non_place(1, names(&[("default", "חיפה")]), square(0.0, 0.0, 0.1, 0.1)),
            non_place(2, names(&[("default", "מחוז חיפה")]), square(-1.0, -1.0, 1.0, 1.0)),
        ]);
        assert_eq!(index.tightest_container_name(0.05, 0.05).as_deref(), Some("חיפה"));
        assert_eq!(index.tightest_container_name(0.5, 0.5).as_deref(), Some("מחוז חיפה"));
    }

    #[test]
    fn tightest_container_name_is_none_outside_every_container() {
        let index = ContainerIndex::new(vec![non_place(1, names(&[("default", "חיפה")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert_eq!(index.tightest_container_name(50.0, 50.0), None);
    }

    #[test]
    fn tightest_container_name_ignores_countries() {
        let index = ContainerIndex::new(vec![country(1, names(&[("default", "ישראל")]), square(-1.0, -1.0, 1.0, 1.0))]);
        assert_eq!(index.tightest_container_name(0.05, 0.05), None);
    }

    #[test]
    fn tightest_container_name_is_none_when_the_container_has_no_default_name() {
        let index = ContainerIndex::new(vec![non_place(1, names(&[("he", "חיפה")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert_eq!(index.tightest_container_name(0.05, 0.05), None);
    }

    /// The name a street is keyed by while the input streams past has to be the same one the document ends up
    /// carrying, or a street would be scoped by one place and displayed in another.
    #[test]
    fn tightest_container_name_is_the_one_enrichment_picks() {
        let index = ContainerIndex::new(vec![
            non_place(1, names(&[("default", "חיפה")]), square(0.0, 0.0, 0.1, 0.1)),
            non_place(2, names(&[("default", "מחוז חיפה")]), square(-1.0, -1.0, 1.0, 1.0)),
            country(3, names(&[("default", "ישראל")]), square(-2.0, -2.0, 2.0, 2.0)),
        ]);
        let mut point_document = PointDocument { location: Some([0.05, 0.05]), ..PointDocument::default() };
        index.enrich(&mut point_document, false);
        assert_eq!(point_document.poi_container.unwrap().get("default").cloned(), index.tightest_container_name(0.05, 0.05));
    }

    /// Rings as they come from OSM wind either way; a point in a hole is outside however its rings wind.
    #[test]
    fn a_point_in_a_hole_is_not_contained() {
        let shell = geo_types::LineString::from(vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)]);
        let hole = geo_types::LineString::from(vec![(0.4, 0.4), (0.6, 0.4), (0.6, 0.6), (0.4, 0.6), (0.4, 0.4)]);
        let council = MultiPolygon::new(vec![geo_types::Polygon::new(shell, vec![hole])]);
        let index = ContainerIndex::new(vec![non_place(1, names(&[("default", "מועצה")]), council)]);
        assert_eq!(index.tightest_container_name(0.5, 0.5), None);
        assert_eq!(index.tightest_container_name(0.2, 0.2).as_deref(), Some("מועצה"));
    }

    #[test]
    fn a_polygon_does_not_yield_to_itself() {
        let index = ContainerIndex::new(vec![place(PlaceRank::Plain, 7, Some("Q1"), names(&[("he", "X")]), square(0.0, 0.0, 0.1, 0.1))]);
        assert!(!index.covered_by_better_place(0.05, 0.05, &set(&["X"]), Some("Q1"), PlaceRank::Plain, 7));
    }
}

