//! Place helpers shared across the two passes: how strongly an element represents its place ([`PlaceRank`], from
//! tags and element type), its searchable names, its estimated population, and — for a relation anchored by a
//! settlement node — that node's location and place kind.
//!
//! Dedup itself is geometric and lives in [`ContainerIndex`](crate::container_index::ContainerIndex): a place
//! feature (node or polygon) is dropped when its representative point falls inside a better-ranked polygon of the
//! same place. This module only supplies the rank, names and anchor that decision needs.

use dashmap::{DashMap, DashSet};
use indexmap::IndexSet;
use planetiler_core::reader::osm::osm_element::{Member, OsmElement, OsmElementType, Relation};
use planetiler_core::reader::source_feature::SourceFeature;
use planetiler_core::reader::with_tags::WithTags;

use crate::osm_number_parser;

/// The finest administrative level that can stand for a settlement.
const MAX_SETTLEMENT_ADMIN_LEVEL: i64 = 8;

/// How strongly an OSM element represents its place, ordered weakest to strongest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PlaceRank {
    /// Not a place at all — a plain container (forest, boundary) that never represents a place.
    None,
    Node,
    Plain,
    ResidentialWay,
    ResidentialRelation,
    RelationWithNode,
}

impl PlaceRank {
    /// The rank for the given ordinal, or [`PlaceRank::None`] for anything out of range.
    pub fn from_ordinal(ordinal: i64) -> PlaceRank {
        match ordinal {
            1 => PlaceRank::Node,
            2 => PlaceRank::Plain,
            3 => PlaceRank::ResidentialWay,
            4 => PlaceRank::ResidentialRelation,
            5 => PlaceRank::RelationWithNode,
            _ => PlaceRank::None,
        }
    }
}

#[derive(Default)]
pub struct PlaceHelper {
    /// Nodes that are members of a place relation (their location anchors it).
    member_node_ids: DashSet<i64>,
    /// Captured world coordinate (x, y) of each recorded member node.
    member_node_to_location: DashMap<i64, (f64, f64)>,
    /// Captured `place` value of each recorded member node.
    member_node_to_place_kind: DashMap<i64, String>,
}

impl PlaceHelper {
    pub fn new() -> PlaceHelper {
        PlaceHelper::default()
    }

    /// Remembers a relation's settlement node members, so their location and place kind can be read back when the
    /// relation itself comes past.
    pub fn record_relation_if_needed(&self, relation: &Relation) {
        if !is_place(relation) && !is_settlement_boundary(relation) {
            return;
        }
        for member in relation.members.iter().filter(|member| is_label_node_member(member)) {
            self.member_node_ids.insert(member.ref_id);
        }
    }

    /// Remembers where an anchor node is and what kind of place it is. The second pass hands over nodes before the
    /// relations that name them, so both are in hand by the time a relation is built.
    pub fn capture_member_node(&self, node_id: i64, world_x: f64, world_y: f64, place_kind: Option<String>) {
        if !self.member_node_ids.contains(&node_id) {
            return;
        }
        self.member_node_to_location.insert(node_id, (world_x, world_y));
        if let Some(place_kind) = place_kind.filter(|kind| !kind.trim().is_empty()) {
            self.member_node_to_place_kind.insert(node_id, place_kind);
        }
    }

    /// The world coordinate to place this feature's point at when it is a relation anchored by a node member (the
    /// member's location), or `None` to fall back to the feature's own geometry.
    pub fn get_label_node_world_location(&self, feature: &dyn SourceFeature) -> Option<(f64, f64)> {
        let relation = relation_of(feature)?;
        relation
            .members
            .iter()
            .filter(|member| is_label_node_member(member))
            .find_map(|member| self.member_node_to_location.get(&member.ref_id).map(|location| *location))
    }

    /// The kind of place this relation's label node is, or `None` when it names none or that node was never seen.
    /// Only the label node counts: admin_centre names the seat of government, which for a regional council is a
    /// settlement inside it rather than the council itself.
    pub fn get_label_node_place_kind(&self, relation: &Relation) -> Option<String> {
        if !is_settlement_boundary(relation) {
            return None;
        }
        relation
            .members
            .iter()
            .filter(|member| member.member_type == OsmElementType::Node && &*member.role == "label")
            .find_map(|member| self.member_node_to_place_kind.get(&member.ref_id).map(|kind| kind.clone()))
    }

    /// The kind of place this feature is: its own `place` tag, or, for an administrative boundary, the kind its
    /// label node is. `None` for a non-place.
    ///
    /// Reading a boundary through its label node is how OSM says "this area is that settlement" without tagging
    /// the boundary as a place, which it is not: a municipality takes in fields the settlement does not.
    pub fn get_place_kind(&self, feature: &dyn SourceFeature) -> Option<String> {
        if let Some(own) = feature.get_string("place").filter(|own| !own.trim().is_empty()) {
            return Some(own);
        }
        relation_of(feature).and_then(|relation| self.get_label_node_place_kind(relation))
    }

    /// How strongly this feature represents its place (see the module docs).
    pub fn calculate_place_rank(&self, feature: &dyn SourceFeature) -> PlaceRank {
        if self.get_place_kind(feature).is_none() {
            return PlaceRank::None;
        }
        if feature.is_point() {
            return PlaceRank::Node;
        }
        let relation = relation_of(feature).is_some();
        if relation && has_node_member(feature) {
            return PlaceRank::RelationWithNode;
        }
        if feature.has_tag_str("landuse", "residential") {
            return if relation { PlaceRank::ResidentialRelation } else { PlaceRank::ResidentialWay };
        }
        PlaceRank::Plain
    }
}

/// The relation a feature was built from, if it was built from one.
fn relation_of(feature: &dyn SourceFeature) -> Option<&Relation> {
    match feature.original_element()? {
        OsmElement::Relation(relation) => Some(relation),
        _ => None,
    }
}

/// A relation's settlement node: a node member with role `admin_centre` or `label`.
fn is_label_node_member(member: &Member) -> bool {
    member.member_type == OsmElementType::Node && matches!(&*member.role, "admin_centre" | "label")
}

/// An administrative area down to municipality level, which may stand for a settlement —
/// [`PlaceHelper::get_place_kind`] decides whether it does.
fn is_settlement_boundary(feature: &dyn WithTags) -> bool {
    feature.has_tag_str("boundary", "administrative")
        && feature.has_tag("admin_level")
        && (1..=MAX_SETTLEMENT_ADMIN_LEVEL).contains(&feature.get_long("admin_level"))
}

/// Whether this relation carries a settlement node member (role admin_centre or label), whose location anchors
/// the relation's point.
pub fn has_node_member(feature: &dyn SourceFeature) -> bool {
    relation_of(feature).is_some_and(|relation| relation.members.iter().any(is_label_node_member))
}

/// The population to index for a place: the parsed `population` tag when present, otherwise a rough default from
/// the place kind. `None` for a feature with no place kind, so callers leave non-places untouched.
pub fn estimate_population(feature: &dyn WithTags, place_kind: Option<&str>) -> Option<i32> {
    let place_kind = place_kind.filter(|kind| !kind.trim().is_empty())?;
    if let Some(parsed) = osm_number_parser::parse_population(feature.get_string("population").as_deref()) {
        return Some(parsed);
    }
    Some(match place_kind {
        "city" => 1_000_000,
        "town" => 50_000,
        "village" => 2_000,
        "hamlet" => 200,
        _ => 20,
    })
}

/// Every name the feature carries, across the default and supported languages.
pub fn get_place_names(feature: &dyn WithTags, languages: &[String]) -> IndexSet<String> {
    std::iter::once("name".to_owned())
        .chain(languages.iter().map(|language| format!("name:{language}")))
        .filter_map(|key| feature.get_string(&key))
        .collect()
}

fn is_place(feature: &dyn WithTags) -> bool {
    feature.get_string("place").is_some_and(|place| !place.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use geo::Rect;
    use geo_types::Point;
    use planetiler_core::reader::simple_feature::SimpleFeature;
    use planetiler_core::tags;
    use planetiler_core::value::Tags;

    use super::*;

    const LABEL_NODE: i64 = 14105355380;

    fn languages() -> Vec<String> {
        vec!["en".to_owned(), "he".to_owned()]
    }

    fn node(tags: Tags) -> SimpleFeature {
        SimpleFeature::create_tags(Point::new(35.0, 32.0), tags)
    }

    fn polygon(tags: Tags) -> SimpleFeature {
        SimpleFeature::create_tags(Rect::new((0.0, 0.0), (1.0, 1.0)).to_polygon(), tags)
    }

    /// An admin boundary relation carrying one node member.
    fn boundary(role: &str, tags: Tags) -> Relation {
        Relation {
            id: 1386836,
            tags,
            members: vec![Member { member_type: OsmElementType::Node, ref_id: LABEL_NODE, role: Arc::from(role) }],
            info: None,
        }
    }

    /// The helper with the label node already seen, as the second pass leaves it.
    fn helper_that_saw(relation: &Relation, node_place_kind: &str) -> PlaceHelper {
        let helper = PlaceHelper::new();
        helper.record_relation_if_needed(relation);
        helper.capture_member_node(LABEL_NODE, 0.5, 0.5, Some(node_place_kind.to_owned()));
        helper
    }

    #[test]
    fn estimate_population_empty_for_non_places() {
        assert_eq!(estimate_population(&tags! { "natural" => "peak" }, None), None);
        assert_eq!(estimate_population(&tags! { "place" => "" }, Some("")), None);
    }

    #[test]
    fn estimate_population_reads_a_kind_the_feature_does_not_carry() {
        let boundary = tags! { "boundary" => "administrative", "population" => "81631" };
        assert_eq!(estimate_population(&boundary, Some("town")), Some(81631));
        assert_eq!(estimate_population(&tags! { "boundary" => "administrative" }, Some("town")), Some(50_000));
    }

    #[test]
    fn estimate_population_prefers_the_tagged_value() {
        assert_eq!(estimate_population(&tags! { "place" => "city", "population" => "83000" }, Some("city")), Some(83000));
    }

    #[test]
    fn estimate_population_falls_back_to_defaults_by_rank() {
        assert_eq!(estimate_population(&tags! { "place" => "city" }, Some("city")), Some(1_000_000));
        assert_eq!(estimate_population(&tags! { "place" => "town" }, Some("town")), Some(50_000));
        assert_eq!(estimate_population(&tags! { "place" => "village" }, Some("village")), Some(2_000));
        assert_eq!(estimate_population(&tags! { "place" => "hamlet" }, Some("hamlet")), Some(200));
        assert_eq!(estimate_population(&tags! { "place" => "isolated_dwelling" }, Some("isolated_dwelling")), Some(20));
    }

    #[test]
    fn calculate_place_rank_is_none_for_a_non_place() {
        let helper = PlaceHelper::new();
        assert_eq!(helper.calculate_place_rank(&node(tags! { "natural" => "peak", "name" => "X" })), PlaceRank::None);
        assert_eq!(helper.calculate_place_rank(&polygon(tags! { "landuse" => "forest", "name" => "X" })), PlaceRank::None);
    }

    #[test]
    fn calculate_place_rank_is_node_for_a_place_node() {
        assert_eq!(PlaceHelper::new().calculate_place_rank(&node(tags! { "place" => "city", "name" => "X" })), PlaceRank::Node);
    }

    #[test]
    fn calculate_place_rank_reads_the_polygon_kind() {
        let helper = PlaceHelper::new();
        assert_eq!(helper.calculate_place_rank(&polygon(tags! { "place" => "town", "name" => "X" })), PlaceRank::Plain);
        assert_eq!(
            helper.calculate_place_rank(&polygon(tags! { "place" => "town", "landuse" => "residential", "name" => "X" })),
            PlaceRank::ResidentialWay
        );
    }

    /// The mapping the OSM wiki asks for: the boundary is the administrative area, and a label node member says
    /// which settlement it bounds.
    #[test]
    fn get_label_node_place_kind_reads_the_kind_off_the_label_node() {
        let relation = boundary("label", tags! { "boundary" => "administrative", "admin_level" => "8", "name" => "נצרת" });
        assert_eq!(helper_that_saw(&relation, "town").get_label_node_place_kind(&relation).as_deref(), Some("town"));
    }

    /// A boundary whose label node fell outside the extract borrows nothing.
    #[test]
    fn get_label_node_place_kind_is_none_when_the_label_node_was_never_seen() {
        let relation = boundary("label", tags! { "boundary" => "administrative", "admin_level" => "8", "name" => "נצרת" });
        let helper = PlaceHelper::new();
        helper.record_relation_if_needed(&relation);
        assert_eq!(helper.get_label_node_place_kind(&relation), None);
    }

    /// admin_centre is the seat of government: a regional council's is one of the villages inside it, a different
    /// place from the council itself.
    #[test]
    fn get_label_node_place_kind_does_not_read_an_admin_centre() {
        let relation =
            boundary("admin_centre", tags! { "boundary" => "administrative", "admin_level" => "8", "name" => "מ.א. עמק יזרעאל" });
        assert_eq!(helper_that_saw(&relation, "village").get_label_node_place_kind(&relation), None);
    }

    /// Below the municipality a boundary is a quarter of a place, not the place.
    #[test]
    fn get_label_node_place_kind_ignores_boundaries_finer_than_a_municipality() {
        let relation = boundary("label", tags! { "boundary" => "administrative", "admin_level" => "10", "name" => "שכונה" });
        assert_eq!(helper_that_saw(&relation, "suburb").get_label_node_place_kind(&relation), None);
    }

    #[test]
    fn get_place_names_collects_default_and_language_names() {
        let feature = node(tags! { "name" => "נצרת", "name:en" => "Nazareth", "name:fr" => "Nazareth-le-Fr" });
        let names: Vec<String> = get_place_names(&feature, &languages()).into_iter().collect();
        assert_eq!(names, vec!["נצרת".to_owned(), "Nazareth".to_owned()]);
    }
}
