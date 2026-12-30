//! How well known a feature is, from 0 to 1, out of its own tags only.

use crate::osm_feature_classifier::Category;

pub const MAX_ELE_M: f64 = 8849.0;
pub const PROMINENCE_FLOOR: f64 = 0.05;
pub const WEIGHT_BASE: f64 = 0.45;
pub const WEIGHT_WIKIPEDIA: f64 = 0.30;
pub const WEIGHT_META: f64 = 0.10;

/// How well known a feature is, from 0 to 1, out of its own tags only.
///
/// A wikipedia tag is the fame signal: a feature with an encyclopedia article is the one a searcher means when an
/// obscure feature shares its name, such as Denali the peak over Denali Law Group, or the John Muir Trail over the
/// John Muir Trail Cabin. Wikidata only counts towards the metadata, since wikidata items are also created in bulk
/// for features nobody looks up.
pub fn compute(
    category: Category,
    ele: f64,
    has_image: bool,
    has_website: bool,
    has_wikidata: bool,
    has_wikipedia: bool,
) -> f32 {
    let ele_normalized = if ele.is_nan() { 0.0 } else { clamp01(ele.max(0.0).ln_1p() / MAX_ELE_M.ln_1p()) };
    let base = clamp01(category.base_score() + category.elevation_weight() * ele_normalized);
    let meta = clamp01(0.40 * flag(has_image) + 0.35 * flag(has_website) + 0.25 * flag(has_wikidata));
    clamp01(PROMINENCE_FLOOR + WEIGHT_BASE * base + WEIGHT_WIKIPEDIA * flag(has_wikipedia) + WEIGHT_META * meta) as f32
}

fn flag(value: bool) -> f64 {
    if value { 1.0 } else { 0.0 }
}

pub fn clamp01(v: f64) -> f64 {
    if v.is_nan() || v < 0.0 {
        0.0
    } else if v > 1.0 {
        1.0
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_ELE: f64 = f64::NAN;

    #[test]
    fn famous_peak_with_wikipedia_ranks_high() {
        assert!(compute(Category::Peak, 4302.0, true, false, true, true) > 0.7);
    }

    #[test]
    fn duplicate_node_with_no_signal_scores_low() {
        let low = compute(Category::Fallback, NO_ELE, false, false, false, false);
        assert!((low - 0.1625).abs() < 1e-4, "baseline was {low}");
        let famous = compute(Category::Peak, 4302.0, true, false, true, true);
        assert!(famous > low * 3.0);
    }

    #[test]
    fn every_category_clears_the_floor() {
        for category in Category::ALL {
            let prominence = compute(*category, NO_ELE, false, false, false, false);
            assert!(prominence >= PROMINENCE_FLOOR as f32, "{category:?} scored {prominence}");
        }
    }

    #[test]
    fn city_outranks_village() {
        assert!(
            compute(Category::PlaceCity, NO_ELE, false, false, false, false)
                > compute(Category::PlaceVillage, NO_ELE, false, false, false, false)
        );
    }

    #[test]
    fn higher_peak_outranks_lower_peak() {
        assert!(
            compute(Category::Peak, 4000.0, false, false, false, false)
                > compute(Category::Peak, 200.0, false, false, false, false)
        );
    }

    #[test]
    fn national_park_scores_above_generic_node() {
        assert!(
            compute(Category::NatureReserve, NO_ELE, false, false, false, false)
                > compute(Category::Fallback, NO_ELE, false, false, false, false)
        );
    }

    #[test]
    fn wikipedia_tag_lifts_a_feature() {
        assert!(
            compute(Category::NaturalSpring, NO_ELE, false, false, true, true)
                > compute(Category::NaturalSpring, NO_ELE, false, false, true, false)
        );
    }

    #[test]
    fn wikipedia_tag_outweighs_the_metadata() {
        assert!(
            compute(Category::Fallback, NO_ELE, false, false, false, true)
                > compute(Category::Fallback, NO_ELE, true, true, true, false)
        );
    }

    #[test]
    fn below_sea_level_peak_is_floored_to_zero_elevation() {
        let below = compute(Category::Peak, -430.0, false, false, false, false);
        let at_sea_level = compute(Category::Peak, 0.0, false, false, false, false);
        assert!((below - at_sea_level).abs() < 1e-6);
    }

    #[test]
    fn peak_scales_with_elevation() {
        assert!(
            compute(Category::Peak, 8849.0, false, false, false, false)
                > compute(Category::Peak, 0.0, false, false, false, false)
        );
    }

    #[test]
    fn output_always_in_unit_range() {
        let prominence = compute(Category::Peak, 8849.0, true, true, true, true);
        assert!((0.0..=1.0).contains(&prominence));
    }

    #[test]
    fn clamp01_bounds_both_ends() {
        assert_eq!(0.0, clamp01(-1.0));
        assert_eq!(1.0, clamp01(2.0));
        assert_eq!(0.5, clamp01(0.5));
    }
}
