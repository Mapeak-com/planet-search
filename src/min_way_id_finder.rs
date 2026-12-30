//! Groups the ways that share a name (an mtb:name, a waterway or a trail name), and once all of them have come past,
//! merges them into connected lines, each represented by its smallest way id.

use std::collections::HashMap;

use geo_types::{Coord, Geometry, LineString};
use planetiler_core::geo::geometry_exception::GeometryResult;
use planetiler_core::reader::source_feature::SourceFeature;
use planetiler_core::reader::with_tags::WithTags;
use planetiler_core::util::loop_line_merger::line_merger::LineMerger;
use planetiler_core::value::Tags;

/// What is kept of a source feature past the call that handed it over: its id, tags, geometry and length.
#[derive(Clone, Debug)]
pub struct CapturedFeature {
    pub id: i64,
    pub tags: Tags,
    pub world_geometry: Geometry<f64>,
    /// The feature as a line, or `None` when it cannot be one.
    pub line: Option<LineString<f64>>,
    pub length_meters: f64,
    pub vector_tile_id: i64,
}

impl CapturedFeature {
    pub fn capture(feature: &dyn SourceFeature, multiplier: i64) -> GeometryResult<CapturedFeature> {
        let line = match feature.can_be_line() {
            true => match feature.line()? {
                Geometry::LineString(line) => Some(line.clone()),
                _ => None,
            },
            false => None,
        };
        Ok(CapturedFeature {
            id: feature.id(),
            tags: feature.tags().clone(),
            world_geometry: feature.world_geometry()?.clone(),
            line,
            length_meters: feature.length_meters()?,
            vector_tile_id: feature.vector_tile_feature_id(multiplier, false),
        })
    }

    /// The first coordinate of the feature's geometry.
    pub fn first_coordinate(&self) -> Option<Coord<f64>> {
        first_coordinate(&self.world_geometry)
    }
}

impl WithTags for CapturedFeature {
    fn tags(&self) -> &Tags {
        &self.tags
    }
}

pub struct MergedFeature {
    pub min_id: i64,
    pub representing_feature: CapturedFeature,
    pub geometry: LineString<f64>,
    pub length: f64,
}

#[derive(Default)]
pub struct MinWayIdFinder {
    pub ids: Vec<i64>,
    pub features: Vec<CapturedFeature>,
}

/// A coordinate rounded to ~0.01 mm, to look a merged line up by any of its points.
#[derive(PartialEq, Eq, Hash)]
struct CoordKey(i64, i64);

impl CoordKey {
    const SCALE: f64 = 1e8;

    fn of(c: &Coord<f64>) -> CoordKey {
        CoordKey((c.x * Self::SCALE).round() as i64, (c.y * Self::SCALE).round() as i64)
    }
}

pub fn first_coordinate(geometry: &Geometry<f64>) -> Option<Coord<f64>> {
    use geo::CoordsIter;
    geometry.coords_iter().next()
}

impl MinWayIdFinder {
    /// Merges the features in one pass, then attributes each one to the merged line holding its first (or last)
    /// coordinate, totalling the length and keeping the smallest id per line. Every coordinate of a merged line is
    /// indexed, so an input's endpoint finds its line whether the output is an open line or a closed ring, where the
    /// merger may start anywhere. Releases the features.
    pub fn get_merged_features(&mut self) -> Vec<MergedFeature> {
        let features = std::mem::take(&mut self.features);
        if features.is_empty() {
            return Vec::new();
        }
        let mut line_merger = LineMerger::new();
        features.iter().for_each(|feature| line_merger.add(&feature.world_geometry));
        let merged_lines = line_merger.get_merged_line_strings();

        let mut coord_to_merged = HashMap::new();
        for (index, line) in merged_lines.iter().enumerate() {
            for coord in &line.0 {
                coord_to_merged.insert(CoordKey::of(coord), index);
            }
        }

        let mut merged: HashMap<usize, MergedFeature> = HashMap::with_capacity(merged_lines.len());
        for feature in features {
            use geo::CoordsIter;
            let (Some(first), Some(last)) =
                (feature.world_geometry.coords_iter().next(), feature.world_geometry.coords_iter().last())
            else {
                continue;
            };
            let Some(&index) =
                coord_to_merged.get(&CoordKey::of(&first)).or_else(|| coord_to_merged.get(&CoordKey::of(&last)))
            else {
                continue;
            };
            match merged.get_mut(&index) {
                Some(entry) => {
                    entry.length += feature.length_meters;
                    if feature.id < entry.min_id {
                        entry.min_id = feature.id;
                        entry.representing_feature = feature;
                    }
                }
                None => {
                    merged.insert(
                        index,
                        MergedFeature {
                            min_id: feature.id,
                            length: feature.length_meters,
                            geometry: merged_lines[index].clone(),
                            representing_feature: feature,
                        },
                    );
                }
            }
        }
        merged.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo_types::line_string;

    fn line_feature(id: i64, x1: f64, y1: f64, x2: f64, y2: f64) -> CapturedFeature {
        let line = line_string![(x: x1, y: y1), (x: x2, y: y2)];
        CapturedFeature {
            id,
            tags: Tags::default(),
            world_geometry: Geometry::LineString(line.clone()),
            line: Some(line),
            length_meters: 1.0,
            vector_tile_id: id,
        }
    }

    fn finder(features: Vec<CapturedFeature>) -> MinWayIdFinder {
        MinWayIdFinder { ids: Vec::new(), features }
    }

    #[test]
    fn should_find_min_way_when_adding_backwards() {
        let merged = finder(vec![line_feature(7, 0.0, 0.0, 1.0, 1.0), line_feature(3, 1.0, 1.0, 2.0, 2.0)]).get_merged_features();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].min_id, 3);
    }

    #[test]
    fn should_find_min_way_when_adding_forward() {
        let merged = finder(vec![line_feature(3, 1.0, 1.0, 2.0, 2.0), line_feature(7, 0.0, 0.0, 1.0, 1.0)]).get_merged_features();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].min_id, 3);
    }

    #[test]
    fn should_not_merge_disconnected_features() {
        let merged = finder(vec![line_feature(3, 0.0, 0.0, 1.0, 1.0), line_feature(7, 2.0, 2.0, 3.0, 3.0)]).get_merged_features();
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn should_merge_multiple_connected_features() {
        let merged = finder(vec![
            line_feature(5, 0.0, 0.0, 1.0, 1.0),
            line_feature(2, 2.0, 2.0, 3.0, 3.0),
            line_feature(9, 1.0, 1.0, 2.0, 2.0),
        ])
        .get_merged_features();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].min_id, 2);
    }

    #[test]
    fn should_merge_self_closing_features() {
        let merged = finder(vec![
            line_feature(5, 0.0, 0.0, 1.0, 1.0),
            line_feature(2, 2.0, 2.0, 3.0, 3.0),
            line_feature(9, 1.0, 1.0, 2.0, 2.0),
            line_feature(10, 3.0, 3.0, 0.0, 0.0),
        ])
        .get_merged_features();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].min_id, 2);
    }
}
