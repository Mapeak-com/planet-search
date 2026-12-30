//! Minimal container for data extracted from OSM route relations. This is held in RAM so keep it small.

use parking_lot::Mutex;
use planetiler_core::reader::osm::osm_relation_info::OsmRelationInfo;

use crate::min_way_id_finder::CapturedFeature;
use crate::point_document::PointDocument;

#[derive(Debug)]
pub struct RelationInfo {
    id: i64,
    /// The relation's search document, built in the first pass; it gets its location once the relation completes.
    pub point_document: PointDocument,
    pub is_super_relation: bool,
    /// What the second pass updates as the relation's members come past, from several threads.
    pub state: Mutex<RelationState>,
}

#[derive(Debug, Default)]
pub struct RelationState {
    pub first_member_id: i64,
    pub second_member_id: i64,
    pub ways_member_ids: Vec<i64>,
    pub relation_member_ids: Vec<i64>,
    pub first_member_feature: Option<CapturedFeature>,
    pub second_member_feature: Option<CapturedFeature>,
    pub length: f64,
    pub untracked_members_dropped: bool,
}

impl RelationState {
    /// Whether every member way and member relation has come past.
    pub fn is_complete(&self) -> bool {
        self.ways_member_ids.is_empty() && self.relation_member_ids.is_empty()
    }
}

impl RelationInfo {
    pub fn new(id: i64, point_document: PointDocument, state: RelationState) -> RelationInfo {
        RelationInfo { id, point_document, is_super_relation: !state.relation_member_ids.is_empty(), state: Mutex::new(state) }
    }
}

impl OsmRelationInfo for RelationInfo {
    fn id(&self) -> i64 {
        self.id
    }
}

/// Removes the first occurrence of `value`, returning whether there was one.
pub fn remove_first(values: &mut Vec<i64>, value: i64) -> bool {
    match values.iter().position(|v| *v == value) {
        Some(index) => {
            values.remove(index);
            true
        }
        None => false,
    }
}
