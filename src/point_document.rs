//! The search document of a point: what Elasticsearch stores for every searchable feature.

use std::collections::HashMap;

use serde::Serialize;

use crate::prominence_calculator::PROMINENCE_FLOOR;

#[derive(Clone, Debug, Serialize)]
pub struct PointDocument {
    pub name: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_names: Option<HashMap<String, Vec<String>>>,
    pub description: HashMap<String, String>,
    /// Names of every place this point falls inside, per language, for "point, place" search.
    #[serde(rename = "poiParentNames", skip_serializing_if = "Option::is_none")]
    pub poi_parent_names: Option<HashMap<String, Vec<String>>>,
    /// The tightest enclosing place, per language, for display.
    #[serde(rename = "poiContainer", skip_serializing_if = "Option::is_none")]
    pub poi_container: Option<HashMap<String, String>>,
    /// The enclosing country, per language, for display.
    #[serde(rename = "poiCountry", skip_serializing_if = "Option::is_none")]
    pub poi_country: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wikidata: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wikimedia_commons: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panoramax: Option<String>,
    #[serde(rename = "poiCategory", skip_serializing_if = "Option::is_none")]
    pub poi_category: Option<String>,
    #[serde(rename = "poiIcon", skip_serializing_if = "Option::is_none")]
    pub poi_icon: Option<String>,
    #[serde(rename = "poiIconColor", skip_serializing_if = "Option::is_none")]
    pub poi_icon_color: Option<String>,
    #[serde(rename = "poiSource", skip_serializing_if = "Option::is_none")]
    pub poi_source: Option<String>,
    #[serde(rename = "poiDifficulty", skip_serializing_if = "Option::is_none")]
    pub poi_difficulty: Option<String>,
    /// Length is in meters.
    #[serde(rename = "poiLength")]
    pub poi_length: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<[f64; 2]>,
    #[serde(rename = "poiProminence")]
    pub poi_prominence: f32,
    #[serde(rename = "poiAreaNormalized", skip_serializing_if = "Option::is_none")]
    pub poi_area_normalized: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intermittent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub population: Option<i32>,
}

impl Default for PointDocument {
    fn default() -> Self {
        PointDocument {
            name: HashMap::new(),
            alt_names: None,
            description: HashMap::new(),
            poi_parent_names: None,
            poi_container: None,
            poi_country: None,
            wikidata: None,
            image: None,
            wikimedia_commons: None,
            panoramax: None,
            poi_category: None,
            poi_icon: None,
            poi_icon_color: None,
            poi_source: None,
            poi_difficulty: None,
            poi_length: 0.0,
            website: None,
            location: None,
            poi_prominence: PROMINENCE_FLOOR as f32,
            poi_area_normalized: None,
            intermittent: None,
            population: None,
        }
    }
}
