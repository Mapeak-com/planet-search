//! Turns the tags of an OSM element into a [`PointDocument`]: the names and descriptions per language, the
//! alternative names, the icon and category, the difficulty and the prominence — everything a search document
//! carries that comes from the tags rather than from the geometry.
//!
//! This is its own type because the profile is not the only caller: the street merge builds a street's document
//! from the way that wins it, and both paths convert identically, from here.

use std::collections::HashMap;
use std::sync::Arc;

use planetiler_core::reader::with_tags::WithTags;

use crate::container_index::ContainerIndex;
use crate::osm_feature_classifier::{self, Category};
use crate::point_document::PointDocument;
use crate::{osm_names, osm_number_parser, place_helper, prominence_calculator};

pub struct PointDocumentFactory {
    supported_languages: Vec<String>,
    container_index: Arc<ContainerIndex>,
}

/// Puts the first non-empty value under `language`, leaving the map untouched when there is none.
pub fn coalesce_into_map(map: &mut HashMap<String, String>, language: &str, value: Option<String>) {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        map.insert(language.to_owned(), value);
    }
}

/// Collects all the alternative names of a feature for a single language and stores them under that language in
/// the alt_names map.
fn add_alternative_names(point_document: &mut PointDocument, feature: &dyn WithTags, language: &str) {
    let alternative_names = osm_names::alternative_names(feature, language);
    if !alternative_names.is_empty() {
        point_document.alt_names.get_or_insert_default().insert(language.to_owned(), alternative_names);
    }
}

/// The element's image: its image tag, or, when it only has numbered ones (image1, image2, ...), the lowest
/// numbered of them.
pub fn get_image_url(feature: &dyn WithTags) -> Option<String> {
    if feature.has_tag("image") {
        return feature.get_string("image");
    }
    feature
        .tags()
        .iter()
        .filter(|(_, value)| !value.is_null())
        .filter_map(|(key, value)| Some((image_number(key)?, value)))
        .min_by_key(|(number, _)| *number)
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

/// The number of a numbered image tag such as `image3`, or `None` for any other key.
fn image_number(key: &str) -> Option<u32> {
    let digits = key.strip_prefix("image")?;
    if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn difficulty(feature: &dyn WithTags) -> Option<&'static str> {
    if let Some(sac_scale) = feature.get_string("sac_scale") {
        return match sac_scale.as_str() {
            "none" => Some("Easy"),
            "T1" => Some("Moderate"),
            "T2" => Some("Hard"),
            "T3" | "T4" | "T5" | "T6" => Some("Very Hard"),
            _ => None,
        };
    }
    if let Some(mtb_scale) = feature.get_string("mtb:scale") {
        return match mtb_scale.as_str() {
            "0" => Some("Easy"),
            "1" => Some("Moderate"),
            "2" => Some("Hard"),
            "3" | "4" | "5" | "6" => Some("Very Hard"),
            _ => None,
        };
    }
    match feature.get_string("tracktype")?.as_str() {
        "grade1" | "grade2" => Some("Easy"),
        "grade3" => Some("Moderate"),
        "grade4" => Some("Hard"),
        "grade5" => Some("Very Hard"),
        _ => None,
    }
}

fn set_icon_color_category(point_document: &mut PointDocument, category: Category) {
    point_document.poi_icon = Some(category.icon().to_owned());
    point_document.poi_icon_color = Some(category.color().to_owned());
    point_document.poi_category = Some(category.poi_category().to_owned());
}

/// How much of the world a polygon covers, as a 0..1 signal — a national park outranks a bench of the same name.
fn normalize_area(area_meters: f64) -> f32 {
    if area_meters.is_nan() || area_meters <= 0.0 {
        return 0.0;
    }
    (area_meters.ln_1p() / 1e11_f64.ln_1p()).clamp(0.0, 1.0) as f32
}

/// A new document from the OSM source at the given location.
fn osm_document(lng: f64, lat: f64) -> PointDocument {
    PointDocument { poi_source: Some("OSM".to_owned()), location: Some([lng, lat]), ..PointDocument::default() }
}

impl PointDocumentFactory {
    pub fn new(supported_languages: Vec<String>, container_index: Arc<ContainerIndex>) -> PointDocumentFactory {
        PointDocumentFactory { supported_languages, container_index }
    }

    /// Converts the tags, with the prominence computed from the feature's own classification.
    fn convert_tags_to_document(&self, point_document: &mut PointDocument, feature: &dyn WithTags) {
        self.convert_tags_with_category(point_document, feature, osm_feature_classifier::classify(feature));
    }

    /// The same conversion, for a caller that has already classified the feature and wants that category to be
    /// the one the prominence is computed from.
    fn convert_tags_with_category(&self, point_document: &mut PointDocument, feature: &dyn WithTags, category: Category) {
        for language in &self.supported_languages {
            coalesce_into_map(&mut point_document.name, language, feature.get_string(&format!("name:{language}")));
            coalesce_into_map(
                &mut point_document.description,
                language,
                feature.get_string(&format!("description:{language}")),
            );
            add_alternative_names(point_document, feature, language);
        }
        coalesce_into_map(&mut point_document.name, "default", feature.get_string("name"));
        coalesce_into_map(&mut point_document.description, "default", feature.get_string("description"));
        add_alternative_names(point_document, feature, "default");
        if let Some(difficulty) = difficulty(feature) {
            point_document.poi_difficulty = Some(difficulty.to_owned());
        }
        point_document.wikidata = feature.get_string("wikidata");
        point_document.image = get_image_url(feature);
        point_document.wikimedia_commons = feature.get_string("wikimedia_commons");
        point_document.panoramax = feature.get_string("panoramax");
        point_document.website = feature.get_string("website");
        if feature.has_tag_str("intermittent", "yes") {
            point_document.intermittent = Some(true);
        }
        let ele = osm_number_parser::parse_elevation(feature.get_string("ele").as_deref()).unwrap_or(f64::NAN);
        let has_image = point_document.image.is_some()
            || point_document.wikimedia_commons.is_some()
            || point_document.panoramax.is_some();
        point_document.poi_prominence = prominence_calculator::compute(
            category,
            ele,
            has_image,
            point_document.website.is_some(),
            point_document.wikidata.is_some(),
            feature.has_tag("wikipedia"),
        );
    }

    /// The document for a hiking, cycling, 4x4 or river route relation. Built while relations are pre-processed,
    /// before any member way has been seen, so it carries no location and is not enriched yet — the profile does
    /// both once the relation's members have given it a geometry. `category` is the relation's category, already
    /// classified by the caller to decide this is a route worth keeping at all.
    pub fn build_route_relation_document(&self, relation: &dyn WithTags, category: Category) -> PointDocument {
        let mut point_document = PointDocument::default();
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_with_category(&mut point_document, relation, category);
        point_document.poi_source = Some("OSM".to_owned());
        point_document
    }

    /// The document for a feature from the external GeoJSON file, whose icon, category and source are given by the
    /// file rather than derived from OSM tags. The difficulty is set before the tag conversion on purpose: a
    /// feature that also carries an OSM difficulty tag is described by the tag.
    pub fn build_external_document(&self, feature: &dyn WithTags, lng: f64, lat: f64) -> PointDocument {
        let mut point_document = PointDocument {
            poi_icon: feature.get_string("poiIcon"),
            poi_icon_color: feature.get_string("poiIconColor"),
            poi_category: feature.get_string("poiCategory"),
            poi_source: feature.get_string("poiSource"),
            poi_difficulty: feature.get_string("poiDifficulty"),
            poi_length: feature.get_string("poiLength").and_then(|length| length.parse().ok()).unwrap_or(0.0),
            location: Some([lng, lat]),
            ..PointDocument::default()
        };
        self.convert_tags_to_document(&mut point_document, feature);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for a single track, merged from every way sharing one `mtb:name`. The mtb name wins over the
    /// plain name, which is often the name of the path the track runs along.
    pub fn build_mtb_document(&self, way: &dyn WithTags, lng: f64, lat: f64, length: f64) -> PointDocument {
        let mut point_document = PointDocument {
            poi_category: Some("Bicycle".to_owned()),
            poi_icon: Some("icon-bike".to_owned()),
            poi_icon_color: Some("gray".to_owned()),
            poi_length: length,
            ..osm_document(lng, lat)
        };
        self.convert_tags_to_document(&mut point_document, way);
        for language in &self.supported_languages {
            coalesce_into_map(&mut point_document.name, language, way.get_string(&format!("mtb:name:{language}")));
        }
        coalesce_into_map(&mut point_document.name, "default", way.get_string("mtb:name"));
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for a river, merged from every way sharing its name.
    pub fn build_waterway_document(&self, way: &dyn WithTags, lng: f64, lat: f64, length: f64) -> PointDocument {
        let mut point_document = PointDocument {
            poi_category: Some("Water".to_owned()),
            poi_icon: Some("icon-river".to_owned()),
            poi_icon_color: Some("#1e80e3".to_owned()),
            poi_length: length,
            ..osm_document(lng, lat)
        };
        self.convert_tags_to_document(&mut point_document, way);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for a named track, path, footway or cycleway, merged from every way sharing its name.
    pub fn build_named_highway_document(&self, way: &dyn WithTags, lng: f64, lat: f64, length: f64) -> PointDocument {
        let category = osm_feature_classifier::classify(way);
        let mut point_document = PointDocument { poi_length: length, ..osm_document(lng, lat) };
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_with_category(&mut point_document, way, category);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for a settlement, park or other place. Enriched as a place, so a place is not given itself as
    /// its own container, and given the population of the kind of place it is — which for a boundary is not one of
    /// its tags. `place_kind` is the kind of place it is, which for a boundary is the kind its label node is, and
    /// `area_meters` the polygon's area, or `None` when the place is a node.
    pub fn build_place_document(
        &self,
        feature: &dyn WithTags,
        place_kind: &str,
        lng: f64,
        lat: f64,
        area_meters: Option<f64>,
    ) -> PointDocument {
        let mut point_document = PointDocument { poi_area_normalized: area_meters.map(normalize_area), ..osm_document(lng, lat) };
        let category = osm_feature_classifier::classify_place(feature, place_kind);
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_with_category(&mut point_document, feature, category);
        point_document.population = place_helper::estimate_population(feature, Some(place_kind));
        self.container_index.enrich(&mut point_document, true);
        point_document
    }

    /// The document for an ordinary point of interest — the flow most OSM features with an icon go through.
    /// `category` is the feature's category, already classified by the caller to decide it has an icon worth
    /// indexing, and `area_meters` the polygon's area, or `None` when the feature is not a polygon.
    pub fn build_point_of_interest_document(
        &self,
        feature: &dyn WithTags,
        lng: f64,
        lat: f64,
        category: Category,
        area_meters: Option<f64>,
    ) -> PointDocument {
        let mut point_document = PointDocument { poi_area_normalized: area_meters.map(normalize_area), ..osm_document(lng, lat) };
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_with_category(&mut point_document, feature, category);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for a named feature that has no icon of its own — searchable, but never drawn on the map.
    ///
    /// The prominence is deliberately computed from the feature's ordinary classification and not from the
    /// icon-less category it is displayed under: the icon-less category exists to decide how to show the feature,
    /// not how notable it is.
    pub fn build_non_icon_document(&self, feature: &dyn WithTags, lng: f64, lat: f64, category: Category) -> PointDocument {
        let mut point_document = osm_document(lng, lat);
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_to_document(&mut point_document, feature);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }

    /// The document for one merged street, from the way that represents it.
    ///
    /// Unlike [`build_non_icon_document`](Self::build_non_icon_document), a street's prominence does come from its
    /// icon-less category: streets are deliberately the least prominent thing in the index, so a street never
    /// outranks a point of interest of the same name.
    pub fn build_street_document(&self, way: &dyn WithTags, lng: f64, lat: f64) -> PointDocument {
        let mut point_document = osm_document(lng, lat);
        let category = osm_feature_classifier::classify_non_icon(way).unwrap_or(Category::NoniconStreet);
        set_icon_color_category(&mut point_document, category);
        self.convert_tags_with_category(&mut point_document, way, category);
        self.container_index.enrich(&mut point_document, false);
        point_document
    }
}
