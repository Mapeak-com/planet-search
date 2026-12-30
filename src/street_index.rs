//! Merges the many OSM ways that make up one named street into a single searchable record. OSM rarely groups a
//! street's ways into a relation, so a street reaches the profile as dozens of unconnected named ways; keying each
//! way by its name scoped to the settlement that contains it collapses them into one street, while keeping "הרצל" in
//! Haifa apart from "הרצל" in Netanya. The smallest OSM way id wins, so the document id maps back to a real,
//! editable element.
//!
//! A street is indexed as soon as a segment takes the lead, rather than once the input pass is over, so the streets
//! — about half the documents of a planet build — are indexed alongside everything else instead of after it. The
//! input is sorted by id and read in order, so the first segment of a street is almost always its smallest; only
//! when the workers finish blocks out of order does a smaller segment come later. It is then indexed too, and the
//! segment it beat is deleted by [`StreetIndex::delete_replaced`], once nothing indexed during the pass is still in
//! flight.
//!
//! There are tens of millions of streets on the planet, so what is held per street is small: the winning way id
//! under a key of two 64-bit hashes.
//!
//! Streets are search only: this feeds Elasticsearch, never the tile layer.

use std::hash::Hasher;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, unbounded};
use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use fnv::FnvHasher;
use planetiler_core::reader::source_feature::SourceFeature;
use planetiler_core::reader::with_tags::WithTags;
use tracing::{info, warn};

use crate::bulk_indexer::{BulkIndexer, BulkOperation};
use crate::elasticsearch_helper::ElasticsearchClient;
use crate::point_document_factory::PointDocumentFactory;

const STREET_HIGHWAYS: [&str; 15] = [
    "motorway", "trunk", "primary", "secondary", "tertiary", "unclassified", "residential", "living_street",
    "pedestrian", "road", "motorway_link", "trunk_link", "primary_link", "secondary_link", "tertiary_link",
];

/// A street outside any settlement has no container to scope its name by, so its name is scoped by the grid cell
/// of its representative point instead — this keeps two same-named rural roads apart while still joining a single
/// road's segments.
const STREET_GRID_DEGREES: f64 = 0.05;

/// Grid cells per row of latitude, to fold a cell into a single number. One past the last cell, so the half-open
/// cell at longitude 180 does not fold onto the first cell of the next row.
const GRID_COLUMNS: i64 = (360.0 / STREET_GRID_DEGREES) as i64 + 1;

/// How many deletes go to Elasticsearch in one request.
const DELETE_BATCH_SIZE: usize = 5_000;

/// A named street scoped to the settlement that holds it, both as 64-bit hashes: at tens of millions of streets,
/// holding the two strings instead is gigabytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct StreetKey {
    name: i64,
    scope: i64,
}

/// Whether a highway tag value is a routable street this index merges.
pub fn is_street_highway(highway: Option<&str>) -> bool {
    highway.is_some_and(|highway| STREET_HIGHWAYS.contains(&highway))
}

/// Whether this feature is a named street line this index should merge.
pub fn is_street(feature: &dyn WithTags) -> bool {
    is_street_highway(feature.get_string("highway").as_deref()) && feature.has_tag("name")
}

pub struct StreetIndex {
    /// The smallest way id seen per street.
    winners: DashMap<StreetKey, i64>,
    /// Ways that were indexed for a street and later lost it to a smaller id.
    replaced: (Sender<i64>, Receiver<i64>),
    /// Segments seen, to report against the number of streets kept — the gap is what this merge exists to collapse.
    segments: AtomicU64,
    bulk_indexer: Option<Arc<BulkIndexer>>,
    points_index: String,
    documents: Option<Arc<PointDocumentFactory>>,
}

impl StreetIndex {
    /// `bulk_indexer` is where the street documents are handed to be indexed, `points_index` the index they are
    /// written to, and `documents` builds a street's document from the way that represents it.
    pub fn new(bulk_indexer: Arc<BulkIndexer>, points_index: String, documents: Arc<PointDocumentFactory>) -> StreetIndex {
        StreetIndex { bulk_indexer: Some(bulk_indexer), documents: Some(documents), ..StreetIndex::merge_only(points_index) }
    }

    /// An index that only merges, with nothing wired up to index the streets it keeps.
    pub fn merge_only(points_index: String) -> StreetIndex {
        StreetIndex {
            winners: DashMap::new(),
            replaced: unbounded(),
            segments: AtomicU64::new(0),
            bulk_indexer: None,
            points_index,
            documents: None,
        }
    }

    /// Records one segment of a street and indexes it when it now represents the street. `container_name` is the
    /// name of the settlement the segment falls in, or `None` when it falls in none — then the point's grid cell
    /// scopes the name instead.
    pub fn add(&self, way: &dyn SourceFeature, container_name: Option<&str>, lng: f64, lat: f64) {
        let name = way.get_string("name").unwrap_or_default();
        if !self.claim(way.id(), &name, container_name, lng, lat) {
            return;
        }
        let (Some(bulk_indexer), Some(documents)) = (&self.bulk_indexer, &self.documents) else {
            return;
        };
        let document = documents.build_street_document(way, lng, lat);
        match BulkOperation::index(&self.points_index, &format!("OSM_way_{}", way.id()), &document) {
            Ok(operation) => bulk_indexer.add(operation),
            Err(_) => bulk_indexer.record_failure(&self.points_index),
        }
    }

    /// Makes the segment the street's representative when its way id is the smallest seen so far, remembering the
    /// way it replaced so its document can be deleted. Returns whether the segment now represents its street.
    pub fn claim(&self, way_id: i64, name: &str, container_name: Option<&str>, lng: f64, lat: f64) -> bool {
        self.segments.fetch_add(1, Ordering::Relaxed);
        let key = StreetKey { name: hash(name), scope: container_name.map_or_else(|| grid_cell(lng, lat), hash) };
        match self.winners.entry(key) {
            Entry::Vacant(vacant) => {
                vacant.insert(way_id);
                true
            }
            Entry::Occupied(mut occupied) if *occupied.get() > way_id => {
                let previous = occupied.insert(way_id);
                let _ = self.replaced.0.send(previous);
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Deletes the documents of the ways that lost their street to a smaller id. Must run once every document
    /// indexed during the input pass has been written, so a delete cannot overtake the write it undoes.
    pub fn delete_replaced(&self, es_client: &ElasticsearchClient) -> anyhow::Result<()> {
        let replaced: Vec<i64> = self.replaced.1.try_iter().collect();
        info!(
            "Street index: {} street segments merged into {} streets; {} indexed out of order and deleted",
            self.segments.load(Ordering::Relaxed),
            self.winners.len(),
            replaced.len()
        );
        self.winners.clear();
        for chunk in replaced.chunks(DELETE_BATCH_SIZE) {
            let mut body = String::new();
            for way_id in chunk {
                BulkOperation::delete(&self.points_index, &format!("OSM_way_{way_id}")).write_to(&mut body);
            }
            let (status, response) = es_client.bulk(body)?;
            if status >= 300 || response["errors"].as_bool().unwrap_or(false) {
                warn!("Street index: some of {} replaced streets could not be deleted", chunk.len());
            }
        }
        Ok(())
    }

    /// The way ids that represent the merged streets, smallest first.
    #[cfg(test)]
    pub fn winning_way_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.winners.iter().map(|entry| *entry.value()).collect();
        ids.sort_unstable();
        ids
    }

    /// The way ids that were indexed for a street and lost it, smallest first. Drains them.
    #[cfg(test)]
    pub fn replaced_way_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.replaced.1.try_iter().collect();
        ids.sort_unstable();
        ids
    }
}

/// A 64-bit FNV-1a hash of a name, so a street key holds two longs instead of two strings. Over tens of millions of
/// streets a 64-bit collision — two unrelated streets merged into one — is vanishingly unlikely, and a grid cell
/// landing on a name's hash more so, since cells occupy a narrow band of small negative numbers.
fn hash(value: &str) -> i64 {
    let mut hasher = FnvHasher::default();
    hasher.write(value.as_bytes());
    hasher.finish() as i64
}

/// A grid-cell scope for a point that falls in no container: negative, to stay clear of the hashes of the
/// containers that have a name.
fn grid_cell(lng: f64, lat: f64) -> i64 {
    let lat_cell = ((lat + 90.0) / STREET_GRID_DEGREES).floor() as i64;
    let lng_cell = ((lng + 180.0) / STREET_GRID_DEGREES).floor() as i64;
    -(lat_cell * GRID_COLUMNS + lng_cell) - 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use planetiler_core::tags;

    /// No point in these tests falls in a container.
    const NO_CONTAINER: Option<&str> = None;

    fn merge_only() -> StreetIndex {
        StreetIndex::merge_only("points".to_owned())
    }

    #[test]
    fn is_street_accepts_named_routable_highways_only() {
        assert!(is_street(&tags! { "highway" => "residential", "name" => "הרצל" }));
        assert!(!is_street(&tags! { "highway" => "residential" }));
        assert!(!is_street(&tags! { "highway" => "path", "name" => "שביל" }));
        assert!(!is_street(&tags! { "name" => "הרצל" }));
    }

    #[test]
    fn merges_same_name_and_city_into_one_street_at_min_id() {
        let index = merge_only();
        index.claim(7, "הרצל", Some("חיפה"), 34.0, 32.0);
        index.claim(3, "הרצל", Some("חיפה"), 34.01, 32.01);
        index.claim(9, "הרצל", Some("חיפה"), 34.02, 32.02);
        assert_eq!(index.winning_way_ids(), vec![3]);
    }

    #[test]
    fn keeps_same_name_in_different_cities_apart() {
        let index = merge_only();
        index.claim(7, "הרצל", Some("חיפה"), 34.0, 32.0);
        index.claim(5, "הרצל", Some("נתניה"), 34.85, 32.3);
        assert_eq!(index.winning_way_ids(), vec![5, 7]);
    }

    /// A street keeps its own identity across the whole city, however far its segments are from each other — the
    /// city, not distance, is the scope.
    #[test]
    fn merges_segments_far_apart_within_the_same_city() {
        let index = merge_only();
        index.claim(7, "הרצל", Some("חיפה"), 34.0, 32.0);
        index.claim(3, "הרצל", Some("חיפה"), 34.4, 32.4);
        assert_eq!(index.winning_way_ids(), vec![3]);
    }

    #[test]
    fn scopes_by_grid_cell_when_there_is_no_city() {
        let index = merge_only();
        index.claim(7, "דרך", NO_CONTAINER, 34.0, 30.0);
        index.claim(3, "דרך", NO_CONTAINER, 34.0, 30.0);
        index.claim(5, "דרך", NO_CONTAINER, 35.0, 31.0);
        assert_eq!(index.winning_way_ids(), vec![3, 5]);
    }

    #[test]
    fn keeps_different_names_in_one_city_apart() {
        let index = merge_only();
        index.claim(7, "הרצל", Some("חיפה"), 34.0, 32.0);
        index.claim(3, "ביאליק", Some("חיפה"), 34.0, 32.0);
        assert_eq!(index.winning_way_ids().len(), 2);
    }

    #[test]
    fn remembers_the_segments_that_lost_their_street() {
        let index = merge_only();
        assert!(index.claim(7, "הרצל", Some("חיפה"), 34.0, 32.0));
        assert!(index.claim(3, "הרצל", Some("חיפה"), 34.01, 32.01));
        assert!(!index.claim(9, "הרצל", Some("חיפה"), 34.02, 32.02));
        assert!(index.claim(1, "הרצל", Some("חיפה"), 34.03, 32.03));
        assert_eq!(index.winning_way_ids(), vec![1]);
        assert_eq!(index.replaced_way_ids(), vec![3, 7]);
    }
}
