//! The document of a container polygon in the bbox index: a place a point can fall inside.

use std::collections::HashMap;

use geo_types::Geometry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BBoxDocument {
    pub name: HashMap<String, String>,
    /// The polygon as GeoJSON, with the lowercase type name the index has always been written with.
    pub bbox: Value,
    pub area: f64,
    pub center: Vec<f64>,
    /// OSM admin_level (2 = country, 0 when not an admin boundary); read back to enrich points.
    #[serde(rename = "adminLevel")]
    pub admin_level: i32,
    /// The `wikidata` id, if any; read back to match a place feature to its polygon.
    pub wikidata: Option<String>,
    /// `PlaceRank` of this polygon; read back to keep the strongest representation. It is `None` (0) exactly when
    /// the polygon is not a place, which is how the dedup tells places from other containers.
    #[serde(rename = "placeRank")]
    pub place_rank: u8,
    /// OSM element id; read back to break ties between same-ranked polygons and exclude self-containment.
    pub id: i64,
}

impl BBoxDocument {
    /// Sets the polygon, as the GeoJSON the `geojson` crate writes for it.
    pub fn set_bbox(&mut self, geometry: &Geometry<f64>) {
        let mut json = serde_json::to_value(geojson::Geometry::from(geometry)).unwrap_or(Value::Null);
        if let Some(kind) = json.get("type").and_then(Value::as_str).map(str::to_lowercase) {
            json["type"] = Value::String(kind);
        }
        self.bbox = json;
    }

    /// The polygon of a document read back from the index, or `None` when it is not a polygon or multipolygon.
    pub fn bbox_geometry(&self) -> Option<Geometry<f64>> {
        let mut json = self.bbox.clone();
        let kind = match json.get("type").and_then(Value::as_str)? {
            "polygon" | "Polygon" => "Polygon",
            "multipolygon" | "MultiPolygon" => "MultiPolygon",
            _ => return None,
        };
        json["type"] = Value::String(kind.to_owned());
        let geometry: geojson::Geometry = serde_json::from_value(json).ok()?;
        Geometry::try_from(geometry).ok()
    }
}
