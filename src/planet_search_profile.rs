//! The Planetiler profile: indexes every searchable OSM feature into Elasticsearch and draws the points and routes
//! layers of the tiles.
//!
//! The processing happens in two passes over the input:
//! 1. The first pass stores what is needed from the route relations and from the ways that are merged by name
//!    (mtb:name, waterways and named trails).
//! 2. The second pass emits a point per relation and per merged group of ways once its last member came past,
//!    using the first point of the merged line, and a point per other searchable feature as it comes past.

use std::sync::Arc;

use dashmap::{DashMap, DashSet};
use geo::{BoundingRect, CoordsIter};
use geo_types::{Coord, Geometry, Point};
use parking_lot::Mutex;
use planetiler_core::config::planetiler_config::PlanetilerConfig;
use planetiler_core::feature_collector::{Feature, FeatureCollector};
use planetiler_core::feature_merge;
use planetiler_core::geo::douglas_peucker_simplifier;
use planetiler_core::geo::geo_utils;
use planetiler_core::geo::geometry_exception::{GeometryException, GeometryResult};
use planetiler_core::profile::Profile;
use planetiler_core::reader::osm::osm_element::{OsmElementType, Relation, Way};
use planetiler_core::reader::osm::osm_relation_info::OsmRelationInfo;
use planetiler_core::reader::source_feature::{SourceFeature, SourceFeatureExt};
use planetiler_core::reader::with_tags::WithTags;
use planetiler_core::value::Value;
use planetiler_core::vector_tile;
use tracing::warn;

use crate::bbox_document::BBoxDocument;
use crate::bulk_indexer::BulkOperation;
use crate::elasticsearch_helper::ElasticRunContext;
use crate::min_way_id_finder::{CapturedFeature, MinWayIdFinder, first_coordinate};
use crate::osm_feature_classifier;
use crate::osm_names;
use crate::place_helper::{self, PlaceHelper};
use crate::point_document::PointDocument;
use crate::point_document_factory::{self, coalesce_into_map};
use crate::relation_info::{RelationInfo, RelationState, remove_first};
use crate::street_index;

/// Containment near a border is fuzzy anyway; ~0.0005° ≈ 50 m trims the polygons hard. This is the ceiling — it is
/// what the big admin boundaries, which hold the bulk of the vertices, are actually simplified by.
const CONTAINER_SIMPLIFY_DEGREES: f64 = 0.0005;

/// The share of a container's own extent the simplification may move its outline by, capped at
/// [`CONTAINER_SIMPLIFY_DEGREES`]. A flat 50 m is a rounding error on a country and more than a tenth of the radius
/// of a village — enough to cut a whole lobe off a small settlement, leaving the streets in it attributed to the
/// regional council instead. Tying the tolerance to the polygon keeps the error proportional.
const CONTAINER_SIMPLIFY_RELATIVE: f64 = 0.01;

pub const POINTS_LAYER_NAME: &str = "global_points";

/// The prefix of a route relation's search document id.
const RELATION_DOC_ID_PREFIX: &str = "OSM_relation_";

/// The lines of the routes whose trail heads are on [`POINTS_LAYER_NAME`], so a route is found by any part of it
/// that crosses the viewport. Each line has its trail head's id and attributes, and a `poiId`.
pub const ROUTES_LAYER_NAME: &str = "global_routes";

/// Values that must never become a container.
const NON_CONTAINER_PLACES: [&str; 11] = [
    "suburb", "neighbourhood", "quarter", "city_block", "borough", "square", "locality", "islet", "farm",
    "isolated_dwelling", "plot",
];

pub struct PlanetSearchProfile {
    config: Arc<PlanetilerConfig>,
    context: Arc<ElasticRunContext>,
    singles: DashMap<String, Arc<Mutex<MinWayIdFinder>>>,
    named_highways: DashMap<String, Arc<Mutex<MinWayIdFinder>>>,
    waterways: DashMap<String, Arc<Mutex<MinWayIdFinder>>>,
    place_helper: PlaceHelper,
    /// The relations the first pass kept, which the second pass needs to tell a member relation that is still
    /// incomplete from one that will never complete.
    tracked_relation_ids: DashSet<i64>,
    /// The length of every completed route relation, the one attribute of its lines not known when its member ways
    /// are drawn. Written in the second pass, only read when the tiles are written.
    route_relation_lengths: DashMap<i64, f64>,
}

/// Whether a way is a named track, path, footway or cycleway, which is searched for as a trail. One tagged
/// construction is not: that is a street still being built, mapped as a footway until it opens, and it would
/// otherwise be searched for as a hiking trail under the street's name.
fn is_named_trail(element: &dyn WithTags) -> bool {
    element.has_tag_any("highway", &["track", "path", "footway", "cycleway"])
        && element.has_tag("name")
        && !element.has_tag("construction")
}

/// Whether a named trail is classified only as a hiking, bicycle or 4x4 trail. Such a trail is searched for but has
/// no point of its own, or every named path in the world would crowd the map, while a trail that classifies as
/// something else, such as ruins, is a point like any other.
fn is_plain_trail(point_document: &PointDocument) -> bool {
    matches!(point_document.poi_icon.as_deref(), Some("icon-hike" | "icon-bike" | "icon-four-by-four"))
}

/// Whether a plain trail has an image to show, which makes it a route in find routes like a route relation. A
/// footway is left out, since a named one is mostly a bridge or a promenade in a city.
fn is_interesting_trail(trail: &dyn WithTags, point_document: &PointDocument) -> bool {
    point_document.image.is_some() && !trail.has_tag_str("highway", "footway")
}

fn is_interesting_point(point_document: &PointDocument) -> bool {
    !point_document.description.is_empty() || point_document.image.is_some() || point_document.panoramax.is_some()
}

/// The lon/lat of a world point.
fn lng_lat(point: &Point<f64>) -> (f64, f64) {
    (geo_utils::get_world_lon(point.x()), geo_utils::get_world_lat(point.y()))
}

fn point_at(coord: Coord<f64>) -> Point<f64> {
    Point(coord)
}

fn as_point(geometry: &Geometry<f64>) -> GeometryResult<Point<f64>> {
    match geometry {
        Geometry::Point(point) => Ok(*point),
        _ => Err(GeometryException::new("not_a_point", "expected a point")),
    }
}

fn first_point(geometry: &Geometry<f64>) -> GeometryResult<Point<f64>> {
    first_coordinate(geometry).map(point_at).ok_or_else(|| GeometryException::new("empty_geometry", "no coordinates"))
}

/// The point a feature is shown at: the centroid of a convex polygon (else a point on its surface), or the first
/// point of any other geometry.
fn representative_point(feature: &dyn SourceFeature) -> GeometryResult<Point<f64>> {
    if feature.can_be_polygon() {
        as_point(feature.centroid_if_convex()?)
    } else {
        first_point(feature.world_geometry()?)
    }
}

/// Repairs the polygon before indexing it. OSM boundaries are sometimes self intersecting, and Elasticsearch
/// rejects such a polygon. Returns a polygon Elasticsearch can index, or `None` when even that failed.
fn repair_polygon_if_needed(polygon: Geometry<f64>) -> Option<Geometry<f64>> {
    if geo_utils::is_valid(&polygon) {
        return Some(polygon);
    }
    let fixed = geo_utils::fix_polygon(&polygon).ok()?;
    let polygonal = matches!(&fixed, Geometry::Polygon(_) | Geometry::MultiPolygon(_));
    (polygonal && fixed.coords_count() > 0 && geo_utils::is_valid(&fixed)).then_some(fixed)
}

/// Simplifying keeps geometry cheap to read and write, since containment near a border is fuzzy anyway. The
/// tolerance scales with the polygon, so a village's outline is not moved as far as a country's — see
/// [`CONTAINER_SIMPLIFY_RELATIVE`]. A simplification that breaks the polygon's validity is repaired, as JTS's
/// Douglas-Peucker simplifier does, and dropped for the original when even that fails, since Elasticsearch rejects
/// an invalid polygon.
fn simplify_container(polygon: Geometry<f64>) -> Geometry<f64> {
    let Some(envelope) = polygon.bounding_rect() else {
        return polygon;
    };
    let extent = (envelope.width() * envelope.height()).sqrt();
    let tolerance = CONTAINER_SIMPLIFY_DEGREES.min(extent * CONTAINER_SIMPLIFY_RELATIVE);
    let simplified = douglas_peucker_simplifier::simplify(&polygon, tolerance);
    let simplified = if geo_utils::is_valid(&simplified) { simplified } else { repair_polygon_if_needed(simplified).unwrap_or(polygon.clone()) };
    let polygonal = matches!(&simplified, Geometry::Polygon(_) | Geometry::MultiPolygon(_));
    if polygonal && simplified.coords_count() > 0 { simplified } else { polygon }
}

/// The first point of a route relation: the end of its first member that the second member does not touch, or the
/// first member's start when the relation has a single member or its first two do not touch.
fn first_point_of_line_relation(
    first_member: &CapturedFeature,
    second_member: Option<&CapturedFeature>,
) -> GeometryResult<Point<f64>> {
    let Some(second_member) = second_member else {
        return first_member
            .first_coordinate()
            .map(point_at)
            .ok_or_else(|| GeometryException::new("empty_geometry", "no coordinates"));
    };
    let ends = |member: &CapturedFeature| -> GeometryResult<(Coord<f64>, Coord<f64>)> {
        let line = member.line.as_ref().ok_or_else(|| GeometryException::new("not_a_line", "member is not a line"))?;
        match (line.0.first(), line.0.last()) {
            (Some(start), Some(end)) => Ok((*start, *end)),
            _ => Err(GeometryException::new("empty_geometry", "empty line")),
        }
    };
    let (first_start, first_end) = ends(first_member)?;
    let (second_start, second_end) = ends(second_member)?;
    if first_start == second_start || first_start == second_end {
        return Ok(point_at(first_end));
    }
    Ok(point_at(first_start))
}

impl PlanetSearchProfile {
    pub fn new(config: Arc<PlanetilerConfig>, context: Arc<ElasticRunContext>) -> PlanetSearchProfile {
        PlanetSearchProfile {
            config,
            context,
            singles: DashMap::new(),
            named_highways: DashMap::new(),
            waterways: DashMap::new(),
            place_helper: PlaceHelper::new(),
            tracked_relation_ids: DashSet::new(),
            route_relation_lengths: DashMap::new(),
        }
    }

    fn multiplier(&self) -> i64 {
        self.config.feature_source_id_multiplier
    }

    fn languages(&self) -> &[String] {
        &self.context.supported_languages
    }

    fn try_process_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<()> {
        if feature.source() == Some("external") {
            return self.process_external_feature(feature, features);
        }
        if self.is_bbox_feature(feature) {
            self.insert_bbox_to_elasticsearch(feature);
        }
        self.process_osm_relation_feature(feature, features)?;
        if self.process_mtb_name_feature(feature, features)?
            || self.process_waterway_feature(feature, features)?
            || self.process_street_feature(feature)?
            || self.process_highway_feature(feature, features)?
            || self.process_place_feature(feature, features)?
            || self.process_other_source_feature(feature, features)?
        {
            return Ok(());
        }
        self.add_non_icon_features_to_elasticsearch(feature)
    }

    /// Indexes a feature of the external file and adds its point to the external layer. A line is a route, so it
    /// is drawn on the routes layer as well, to be found wherever it crosses the viewport like an OSM route is.
    fn process_external_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<()> {
        let point = representative_point(feature)?;
        let (lng, lat) = lng_lat(&point);
        let point_document = self.context.document_factory.build_external_document(feature, lng, lat);
        let doc_id = format!(
            "{}_{}",
            point_document.poi_source.as_deref().unwrap_or("null"),
            feature.get_string("identifier").unwrap_or_else(|| "null".to_owned())
        );
        self.insert_point_to_elasticsearch(&point_document, &doc_id);

        let tile_feature = features
            .geometry("external", Geometry::Point(point))
            .set_attr("poiId", doc_id.as_str())
            .set_attr("identifier", feature.get_string("identifier"))
            .set_attr("poiUserId", feature.get_string("poiUserId"))
            .set_id(feature.id());
        self.set_feature_properties_from_point_document(tile_feature, &point_document);

        if feature.can_be_line() && !feature.can_be_polygon() {
            let route_feature = features
                .line(ROUTES_LAYER_NAME)
                .set_attr("identifier", feature.get_string("identifier"))
                .set_attr("poiUserId", feature.get_string("poiUserId"))
                .set_id(feature.id());
            self.set_route_properties(route_feature, &point_document, &doc_id);
        }
        Ok(())
    }

    /// Counts a way towards the route relations it is a member of, super relations included, and emits a
    /// relation's trail head once its last member came past.
    ///
    /// The way is also drawn on the routes layer once per relation, so each route is found and filtered on its
    /// own. Rivers are not routes, and an unnamed relation has no trail head. Its length is added when the tile is
    /// written, see [`Profile::post_process_layer_features`].
    ///
    /// Only ways count: Planetiler passes a relation's node members by too, and a node would complete a relation
    /// that has no ways, or stand in for the way that shares its id.
    fn process_osm_relation_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<()> {
        if feature.is_point() {
            return Ok(());
        }
        let relations = feature.relation_info_with_super::<RelationInfo>(true);
        if relations.is_empty() {
            return Ok(());
        }
        let captured = CapturedFeature::capture(feature, self.multiplier())?;
        for member in &relations {
            let relation = &member.relation;
            if feature.can_be_line()
                && relation.point_document.poi_icon.as_deref() != Some("icon-river")
                && !relation.point_document.name.is_empty()
            {
                let route_feature = features
                    .line(ROUTES_LAYER_NAME)
                    .set_id(relation.vector_tile_feature_id(self.multiplier() as i32));
                self.set_route_properties(route_feature, &relation.point_document, &format!("{RELATION_DOC_ID_PREFIX}{}", relation.id()));
            }
            let mut state = relation.state.lock();
            self.drop_untracked_relation_members(&mut state);
            if state.first_member_id == feature.id() {
                state.first_member_feature = Some(captured.clone());
            }
            if state.second_member_id == feature.id() {
                state.second_member_feature = Some(captured.clone());
            }
            if remove_first(&mut state.ways_member_ids, feature.id()) {
                state.length += captured.length_meters;
            }
        }

        handle_super_relation_members_update(&relations);

        for member in &relations {
            let relation = &member.relation;
            let state = relation.state.lock();
            if !state.is_complete() || relation.point_document.name.is_empty() {
                continue;
            }
            let Some(first_member) = state.first_member_feature.as_ref() else {
                continue;
            };
            let point = first_point_of_line_relation(first_member, state.second_member_feature.as_ref())?;
            let length = state.length;
            drop(state);
            let (lng, lat) = lng_lat(&point);
            let mut point_document = relation.point_document.clone();
            point_document.location = Some([lng, lat]);
            point_document.poi_length = length;
            self.context.container_index.enrich(&mut point_document, false);
            self.insert_point_to_elasticsearch(&point_document, &format!("{RELATION_DOC_ID_PREFIX}{}", relation.id()));
            self.route_relation_lengths.insert(relation.id(), length);

            let tile_feature = features
                .geometry(POINTS_LAYER_NAME, Geometry::Point(point))
                .set_id(relation.vector_tile_feature_id(self.multiplier() as i32));
            self.set_feature_properties_from_point_document(tile_feature, &point_document);
        }
        Ok(())
    }

    /// Records a way of a group merged by name, and once the group's last way came past, returns its merged lines.
    fn collect_group_member(
        &self,
        group: &Mutex<MinWayIdFinder>,
        feature: &dyn SourceFeature,
    ) -> GeometryResult<Option<Vec<crate::min_way_id_finder::MergedFeature>>> {
        let mut finder = group.lock();
        remove_first(&mut finder.ids, feature.id());
        if feature.can_be_line() {
            finder.features.push(CapturedFeature::capture(feature, self.multiplier())?);
        }
        if !finder.ids.is_empty() {
            return Ok(None);
        }
        Ok(Some(finder.get_merged_features()))
    }

    fn process_mtb_name_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<bool> {
        let Some(mtb_name) = feature.get_string("mtb:name") else {
            return Ok(false);
        };
        let Some(single) = self.singles.get(&mtb_name).map(|group| group.clone()) else {
            return Ok(false);
        };
        let Some(merged_features) = self.collect_group_member(&single, feature)? else {
            return Ok(true);
        };
        for merged in merged_features {
            let min_id_feature = &merged.representing_feature;
            let point = first_point(&Geometry::LineString(merged.geometry.clone()))?;
            let (lng, lat) = lng_lat(&point);
            let point_document = self.context.document_factory.build_mtb_document(min_id_feature, lng, lat, merged.length);
            let doc_id = format!("OSM_way_{}", merged.min_id);
            let tile_id = min_id_feature.vector_tile_id;
            self.insert_point_to_elasticsearch(&point_document, &doc_id);
            let tile_feature = features.geometry(POINTS_LAYER_NAME, Geometry::Point(point)).set_id(tile_id);
            self.set_feature_properties_from_point_document(tile_feature, &point_document);
            let route_feature = features.geometry(ROUTES_LAYER_NAME, Geometry::LineString(merged.geometry)).set_id(tile_id);
            self.set_route_properties(route_feature, &point_document, &doc_id);
        }
        Ok(true)
    }

    /// Merges the named waterway ways the first pass grouped by name into one point per connected stretch, once
    /// every way of that name has come past.
    ///
    /// Points are left alone: a group is keyed by name alone, so a waterfall node that happens to share the name of
    /// a waterway way anywhere in the world is not one of its members, and would otherwise be swallowed here
    /// without ever being indexed.
    fn process_waterway_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<bool> {
        if !feature.has_tag("waterway") || feature.is_point() {
            return Ok(false);
        }
        let Some(name) = feature.get_string("name") else {
            return Ok(false);
        };
        let Some(waterway) = self.waterways.get(&name).map(|group| group.clone()) else {
            return Ok(false);
        };
        let part_of_river_relation = feature
            .relation_info::<RelationInfo>()
            .iter()
            .any(|member| member.relation.point_document.poi_icon.as_deref() == Some("icon-river"));
        if part_of_river_relation {
            return Ok(true);
        }
        let Some(merged_features) = self.collect_group_member(&waterway, feature)? else {
            return Ok(true);
        };
        for merged in merged_features {
            let min_id_feature = &merged.representing_feature;
            let point = first_point(&Geometry::LineString(merged.geometry.clone()))?;
            let (lng, lat) = lng_lat(&point);
            let point_document =
                self.context.document_factory.build_waterway_document(min_id_feature, lng, lat, merged.length);
            self.insert_point_to_elasticsearch(&point_document, &format!("OSM_way_{}", merged.min_id));
            if !is_interesting_point(&point_document) {
                continue;
            }
            let tile_feature =
                features.geometry(POINTS_LAYER_NAME, Geometry::Point(point)).set_id(min_id_feature.vector_tile_id);
            self.set_feature_properties_from_point_document(tile_feature, &point_document);
        }
        Ok(true)
    }

    /// Highways without a name are neither searched nor drawn, and highway nodes (bus stops, etc.) are left to the
    /// other flows.
    fn process_highway_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<bool> {
        if !feature.has_tag("highway") {
            return Ok(false);
        }
        if !feature.has_tag("name") {
            return Ok(true);
        }
        if feature.is_point() {
            return Ok(false);
        }
        if !is_named_trail(feature) {
            return Ok(true);
        }
        let name = feature.get_string("name").unwrap_or_default();
        let Some(highway) = self.named_highways.get(&name).map(|group| group.clone()) else {
            return Ok(true);
        };
        let Some(merged_features) = self.collect_group_member(&highway, feature)? else {
            return Ok(true);
        };
        for merged in merged_features {
            let min_id_feature = &merged.representing_feature;
            let point = first_point(&Geometry::LineString(merged.geometry.clone()))?;
            let (lng, lat) = lng_lat(&point);
            let point_document =
                self.context.document_factory.build_named_highway_document(min_id_feature, lng, lat, merged.length);
            let doc_id = format!("OSM_way_{}", merged.min_id);
            self.insert_point_to_elasticsearch(&point_document, &doc_id);

            let plain_trail = is_plain_trail(&point_document);
            if plain_trail && !is_interesting_trail(min_id_feature, &point_document) {
                continue;
            }
            let tile_id = min_id_feature.vector_tile_id;
            let tile_feature = features.geometry(POINTS_LAYER_NAME, Geometry::Point(point)).set_id(tile_id);
            self.set_feature_properties_from_point_document(tile_feature, &point_document);
            if plain_trail {
                let route_feature =
                    features.geometry(ROUTES_LAYER_NAME, Geometry::LineString(merged.geometry)).set_id(tile_id);
                self.set_route_properties(route_feature, &point_document, &doc_id);
            }
        }
        Ok(true)
    }

    /// Hands a named street line to the street merge: the street's segments are keyed by name and enclosing
    /// container so its many ways collapse into one search document under its minimal way id. Streets are search
    /// only, so this never emits a tile feature.
    fn process_street_feature(&self, feature: &dyn SourceFeature) -> GeometryResult<bool> {
        if !street_index::is_street(feature) || !feature.can_be_line() {
            return Ok(false);
        }
        let (lng, lat) = lng_lat(&first_point(feature.line()?)?);
        let container_name = self.context.container_index.tightest_container_name(lat, lng);
        self.context.street_index.add(feature, container_name.as_deref(), lng, lat);
        Ok(true)
    }

    /// Places get their own flow, so a place is searchable by name even when it has no dedicated place node
    /// (common in Israel), while a place with several representations shows up only once. A representation — node
    /// or polygon — is dropped when a better-ranked polygon of the same place already carries its representative
    /// point (the node, or the polygon's convex centre): either the polygon encloses that point or its centre sits
    /// within a few km of it, per the container index. Whatever is skipped here still serves as a bbox container,
    /// indexed separately by [`Self::insert_bbox_to_elasticsearch`].
    ///
    /// An administrative boundary is a place here when its label node says which place it bounds; the node is
    /// then dropped as a weaker copy of it. Every place node is remembered on the way past, because a relation
    /// still to come may be anchored by it. A nameless place is left to the generic flow.
    fn process_place_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<bool> {
        if feature.is_point() {
            let world = first_point(feature.world_geometry()?)?;
            self.place_helper.capture_member_node(feature.id(), world.x(), world.y(), feature.get_string("place"));
        }
        let Some(place_kind) = self.place_helper.get_place_kind(feature) else {
            return Ok(false);
        };
        if !osm_names::has_searchable_name(feature, self.languages()) {
            return Ok(false);
        }
        let point = match self.place_helper.get_label_node_world_location(feature) {
            Some((x, y)) => Point::new(x, y),
            None => representative_point(feature)?,
        };
        let (lng, lat) = lng_lat(&point);
        let covered_by_better_place = self.context.container_index.covered_by_better_place(
            lat,
            lng,
            &place_helper::get_place_names(feature, self.languages()),
            feature.get_string("wikidata").as_deref(),
            self.place_helper.calculate_place_rank(feature),
            feature.id(),
        );
        if covered_by_better_place {
            return Ok(true);
        }
        let area_meters = if feature.can_be_polygon() { Some(feature.area_meters()?) } else { None };
        let point_document = self.context.document_factory.build_place_document(feature, &place_kind, lng, lat, area_meters);
        self.insert_point_to_elasticsearch(&point_document, &self.source_feature_to_document_id(feature));
        let tile_feature = features
            .geometry(POINTS_LAYER_NAME, Geometry::Point(point))
            .set_id(feature.vector_tile_feature_id(self.multiplier(), false));
        self.set_feature_properties_from_point_document(tile_feature, &point_document);
        Ok(true)
    }

    /// A feature with nothing to search or show by is left to the non-icon flow, and so is one that classifies as
    /// a plain search result. A place polygon that got this far was dropped by the place flow, and stays dropped.
    fn process_other_source_feature(&self, feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) -> GeometryResult<bool> {
        if !osm_names::has_searchable_name(feature, self.languages())
            && !feature.has_tag("wikidata")
            && point_document_factory::get_image_url(feature).is_none()
            && !feature.has_tag("panoramax")
            && !feature.has_tag("description")
            && !feature.has_tag("ref:IL:inature")
        {
            return Ok(false);
        }
        let tile_id = feature.vector_tile_feature_id(self.multiplier(), false);
        let doc_id = self.source_feature_to_document_id(feature);
        let point = representative_point(feature)?;
        let category = osm_feature_classifier::classify(feature);
        if category.icon() == "icon-search" {
            return Ok(false);
        }
        if feature.get_string("place").is_some() && !feature.is_point() {
            return Ok(true);
        }
        let (lng, lat) = lng_lat(&point);
        let area_meters = if feature.can_be_polygon() { Some(feature.area_meters()?) } else { None };
        let point_document =
            self.context.document_factory.build_point_of_interest_document(feature, lng, lat, category, area_meters);
        self.insert_point_to_elasticsearch(&point_document, &doc_id);
        if matches!(point_document.poi_icon.as_deref(), Some("icon-peak" | "icon-river"))
            && !is_interesting_point(&point_document)
        {
            return Ok(true);
        }
        let tile_feature = features.geometry(POINTS_LAYER_NAME, Geometry::Point(point)).set_id(tile_id);
        self.set_feature_properties_from_point_document(tile_feature, &point_document);
        Ok(true)
    }

    fn add_non_icon_features_to_elasticsearch(&self, feature: &dyn SourceFeature) -> GeometryResult<()> {
        if !osm_names::has_searchable_name(feature, self.languages()) {
            return Ok(());
        }
        let Some(category) = osm_feature_classifier::classify_non_icon(feature) else {
            return Ok(());
        };
        let doc_id = self.source_feature_to_document_id(feature);
        let (lng, lat) = lng_lat(&representative_point(feature)?);
        let point_document = self.context.document_factory.build_non_icon_document(feature, lng, lat, category);
        self.insert_point_to_elasticsearch(&point_document, &doc_id);
        Ok(())
    }

    fn insert_point_to_elasticsearch(&self, point_document: &PointDocument, doc_id: &str) {
        let index = &self.context.points_index_target;
        match BulkOperation::index(index, doc_id, point_document) {
            Ok(operation) => self.context.bulk_listener.add(operation),
            Err(_) => self.context.bulk_listener.record_failure(index),
        }
    }

    fn insert_bbox_to_elasticsearch(&self, feature: &dyn SourceFeature) {
        let document_id = self.source_feature_to_document_id(feature);
        let Ok(polygon) = feature.polygon() else {
            return;
        };
        let Some(polygon) = repair_polygon_if_needed(geo_utils::world_to_lat_lon_coords(polygon)) else {
            return;
        };
        let simplified = simplify_container(polygon);
        let bbox = (|| -> GeometryResult<BBoxDocument> {
            let center = first_point(&geo_utils::world_to_lat_lon_coords(feature.centroid()?))?;
            let mut bbox = BBoxDocument {
                area: feature.area_meters()?,
                admin_level: if feature.has_tag("admin_level") { feature.get_long("admin_level") as i32 } else { 0 },
                wikidata: feature.get_string("wikidata"),
                place_rank: self.place_helper.calculate_place_rank(feature) as u8,
                id: feature.id(),
                center: vec![center.x(), center.y()],
                ..BBoxDocument::default()
            };
            bbox.set_bbox(&simplified);
            for language in self.languages() {
                coalesce_into_map(&mut bbox.name, language, feature.get_string(&format!("name:{language}")));
            }
            coalesce_into_map(&mut bbox.name, "default", feature.get_string("name"));
            Ok(bbox)
        })();
        let index = &self.context.bbox_index_target;
        match bbox.ok().and_then(|bbox| BulkOperation::index(index, &document_id, &bbox).ok()) {
            Some(operation) => self.context.bulk_listener.add(operation),
            None => {
                self.context.bulk_listener.record_failure(index);
                warn!("Failed to index the bounding box of {document_id}");
            }
        }
    }

    /// Drops the member relations that were not tracked in the first pass, such as the node-only bus routes a
    /// national park puts in its hiking routes, since no way will ever complete them and the relation would wait
    /// for them forever.
    ///
    /// It runs once per relation, on the first way of the second pass, when the first pass has recorded every
    /// tracked relation. A relation made only of member relations takes its first point from its first two, so
    /// when either of them is dropped the choice moves on to the members that are left. The first and second
    /// members are relations only when the relation has no ways — which still holds here, before any way was
    /// removed — and they are checked for that first, since a way can share its id with a dropped relation.
    fn drop_untracked_relation_members(&self, relation: &mut RelationState) {
        if relation.untracked_members_dropped {
            return;
        }
        relation.untracked_members_dropped = true;
        let (kept, dropped): (Vec<i64>, Vec<i64>) =
            relation.relation_member_ids.iter().partition(|id| self.tracked_relation_ids.contains(id));
        relation.relation_member_ids = kept;
        let starts_at_member_relation = relation.ways_member_ids.is_empty();
        let start_member_dropped =
            dropped.contains(&relation.first_member_id) || dropped.contains(&relation.second_member_id);
        if starts_at_member_relation && start_member_dropped && !relation.relation_member_ids.is_empty() {
            relation.first_member_id = relation.relation_member_ids[0];
            relation.second_member_id = relation.relation_member_ids.get(1).copied().unwrap_or(-1);
        }
    }

    fn set_feature_properties_from_point_document(&self, tile_feature: &mut Feature<'_>, point_document: &PointDocument) {
        tile_feature
            .set_attr("wikidata", point_document.wikidata.clone())
            .set_attr("wikimedia_commons", point_document.wikimedia_commons.clone())
            .set_attr("image", point_document.image.clone())
            .set_attr("panoramax", point_document.panoramax.clone())
            .set_attr("website", point_document.website.clone())
            .set_attr("poiIcon", point_document.poi_icon.clone())
            .set_attr("poiIconColor", point_document.poi_icon_color.clone())
            .set_attr("poiCategory", point_document.poi_category.clone())
            .set_attr("poiSource", point_document.poi_source.clone())
            .set_attr("poiLength", point_document.poi_length)
            .set_attr("poiDifficulty", point_document.poi_difficulty.clone())
            .set_zoom_range(7, 14)
            .set_buffer_pixels(0.0);
        for language in self.languages() {
            tile_feature.set_attr(format!("name:{language}"), point_document.name.get(language).cloned());
            tile_feature.set_attr(format!("description:{language}"), point_document.description.get(language).cloned());
        }
        if let Some(name) = point_document.name.get("default") {
            tile_feature.set_attr("name", name.as_str());
        }
        if let Some(description) = point_document.description.get("default") {
            tile_feature.set_attr("description", description.as_str());
        }
    }

    /// A route line has its trail head's attributes and the id of its search document, which also keeps two routes
    /// otherwise alike from being merged into one line. It is kept however short, as it is what a route crossing
    /// the viewport is found by.
    fn set_route_properties(&self, route_feature: &mut Feature<'_>, point_document: &PointDocument, poi_id: &str) {
        self.set_feature_properties_from_point_document(route_feature, point_document);
        route_feature.set_attr("poiId", poi_id).set_min_pixel_size(0.0).set_buffer_pixels(4.0);
    }

    fn is_bbox_feature(&self, feature: &dyn SourceFeature) -> bool {
        if !feature.can_be_polygon() || !osm_names::has_searchable_name(feature, self.languages()) {
            return false;
        }
        let is_decent_city = feature.has_tag_str("boundary", "administrative")
            && feature.has_tag("admin_level")
            && (1..=8).contains(&feature.get_long("admin_level"));
        if is_decent_city {
            return true;
        }
        if feature.get_string("place").is_some_and(|place| !NON_CONTAINER_PLACES.contains(&place.as_str())) {
            return true;
        }
        feature.has_tag_str("landuse", "forest")
            || feature.has_tag_str("leisure", "nature_reserve")
            || feature.has_tag_str("boundary", "national_park")
            || feature.has_tag_str("boundary", "protected_area")
    }

    fn source_feature_to_document_id(&self, feature: &dyn SourceFeature) -> String {
        let kind = match feature.vector_tile_feature_id(self.multiplier(), false).rem_euclid(10) {
            1 => "node_",
            2 => "way_",
            _ => "relation_",
        };
        format!("OSM_{kind}{}", feature.id())
    }

    /// Adds a way of a group merged by name, creating the group on its first way.
    fn record_group_member(groups: &DashMap<String, Arc<Mutex<MinWayIdFinder>>>, name: String, way_id: i64) {
        groups.entry(name).or_default().lock().ids.push(way_id);
    }
}

/// Removes the relation members that are part of super relations and have completed: for each way, any relation
/// it completes is removed from its super relations, until nothing changes, so that at some point all the ways
/// and relations of a super relation are gone and it can be indexed and drawn. It also hands the first and second
/// member features up, in case they are needed to determine the first point of the super relation.
fn handle_super_relation_members_update(
    relations: &[planetiler_core::reader::osm::osm_relation_info::RelationMember<RelationInfo>],
) {
    loop {
        let mut removed_element = false;
        for member in relations {
            let relation = &member.relation;
            let (complete, length, first, second) = {
                let state = relation.state.lock();
                (state.is_complete(), state.length, state.first_member_feature.clone(), state.second_member_feature.clone())
            };
            if !complete {
                continue;
            }
            for super_member in relations {
                let super_relation = &super_member.relation;
                if !super_relation.is_super_relation || Arc::ptr_eq(super_relation, relation) {
                    continue;
                }
                let mut super_state = super_relation.state.lock();
                if remove_first(&mut super_state.relation_member_ids, relation.id()) {
                    super_state.length += length;
                    removed_element = true;
                    if super_state.first_member_id == relation.id() {
                        super_state.first_member_feature = first.clone();
                        super_state.second_member_feature = second.clone();
                    }
                }
            }
        }
        if !removed_element {
            return;
        }
    }
}

impl Profile for PlanetSearchProfile {
    fn preprocess_osm_relation(&self, relation: &Relation) -> Option<Vec<Arc<dyn OsmRelationInfo>>> {
        self.place_helper.record_relation_if_needed(relation);
        if relation.has_tag_str("state", "proposed") {
            return None;
        }
        let category = osm_feature_classifier::classify(relation);
        if category.icon() != "icon-river" && !matches!(category.poi_category(), "Bicycle" | "Hiking" | "4x4") {
            return None;
        }
        let member_ids = |member_type: OsmElementType| -> Vec<i64> {
            relation.members.iter().filter(|member| member.member_type == member_type).map(|member| member.ref_id).collect()
        };
        let ways_member_ids = member_ids(OsmElementType::Way);
        let relation_member_ids = member_ids(OsmElementType::Relation);
        let start_members = if ways_member_ids.is_empty() { &relation_member_ids } else { &ways_member_ids };
        let (first_member_id, second_member_id) = match start_members.as_slice() {
            [] => return None,
            [first] => (*first, -1),
            [first, second, ..] => (*first, *second),
        };
        let point_document = self.context.document_factory.build_route_relation_document(relation, category);
        let state = RelationState {
            first_member_id,
            second_member_id,
            ways_member_ids,
            relation_member_ids,
            ..RelationState::default()
        };
        self.tracked_relation_ids.insert(relation.id);
        Some(vec![Arc::new(RelationInfo::new(relation.id, point_document, state))])
    }

    fn preprocess_osm_way(&self, way: &Way) {
        if let Some(mtb_name) = way.get_string("mtb:name") {
            PlanetSearchProfile::record_group_member(&self.singles, mtb_name, way.id);
            return;
        }
        if way.has_tag("waterway") && way.has_tag("name") {
            PlanetSearchProfile::record_group_member(&self.waterways, way.get_string("name").unwrap_or_default(), way.id);
            return;
        }
        if is_named_trail(way) {
            PlanetSearchProfile::record_group_member(&self.named_highways, way.get_string("name").unwrap_or_default(), way.id);
        }
    }

    /// A feature whose geometry is broken is skipped.
    fn process_feature(&self, source_feature: &dyn SourceFeature, features: &mut FeatureCollector<'_>) {
        let _ = self.try_process_feature(source_feature, features);
    }

    /// Merges each route's lines in a tile, and gives a route relation's lines its length. A relation cut by the
    /// edge of the extract never completes, and is drawn without a length.
    fn post_process_layer_features(&self, layer: &str, _zoom: u32, items: &mut Vec<vector_tile::Feature>) -> GeometryResult<()> {
        if layer != ROUTES_LAYER_NAME {
            return Ok(());
        }
        let mut merged = feature_merge::merge_line_strings(std::mem::take(items), 0.0, 0.1, 4.0);
        for feature in &mut merged {
            let Some(relation_id) = feature
                .get_string("poiId")
                .and_then(|poi_id| poi_id.strip_prefix(RELATION_DOC_ID_PREFIX).and_then(|id| id.parse::<i64>().ok()))
            else {
                continue;
            };
            feature.tags.shift_remove("poiLength");
            if let Some(length) = self.route_relation_lengths.get(&relation_id) {
                feature.tags.insert("poiLength".to_owned(), Value::Double(*length));
            }
        }
        *items = merged;
        Ok(())
    }

    fn name(&self) -> String {
        "Trails POIs overlay".to_owned()
    }

    fn description(&self) -> Option<String> {
        Some("Overlay for walking and bicycle routes".to_owned())
    }

    fn attribution(&self) -> Option<String> {
        Some(r#"<a href="https://www.openstreetmap.org/copyright" target="_blank">&copy; OpenStreetMap contributors</a>"#.to_owned())
    }

    fn is_overlay(&self) -> bool {
        true
    }
}
