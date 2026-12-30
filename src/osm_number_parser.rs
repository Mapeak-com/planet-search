//! Numbers read out of free-text OSM tags: populations and elevations.

use std::sync::LazyLock;

use regex::Regex;

static FIRST_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-?\d[\d ,']*(?:\.\d+)?").unwrap());
static POPULATION_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-?\d[\d ,.']*").unwrap());
const FEET_TO_METERS: f64 = 0.3048;

/// The population a `population` tag gives: its first number, with grouping marks dropped, when positive.
pub fn parse_population(raw: Option<&str>) -> Option<i32> {
    let found = POPULATION_DIGITS.find(raw?)?;
    let digits: String = found.as_str().chars().filter(|c| !matches!(c, ' ' | ',' | '.' | '\'')).collect();
    let value: i64 = digits.parse().ok()?;
    (value > 0).then(|| value.min(i64::from(i32::MAX)) as i32)
}

/// The elevation an `ele` tag gives, in meters: its first number, converted when the tag says it is in feet.
pub fn parse_elevation(raw: Option<&str>) -> Option<f64> {
    let raw = raw?;
    let found = FIRST_NUMBER.find(raw)?;
    let digits: String = found.as_str().chars().filter(|c| !matches!(c, ' ' | ',' | '\'')).collect();
    let number: f64 = digits.parse().ok()?;
    Some(if is_feet(raw) { number * FEET_TO_METERS } else { number })
}

fn is_feet(raw: &str) -> bool {
    let text = raw.to_lowercase();
    let text = text.trim();
    text.ends_with("ft") || text.ends_with("feet") || text.ends_with("foot") || text.ends_with('\'')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn population_parses_to_positive_int() {
        for (raw, expected) in [
            ("4302", 4302),
            ("14,115", 14115),
            ("1 000", 1000),
            ("14115 ft", 14115),
            ("1,234 m", 1234),
            ("5000 (2011)", 5000),
            ("1.234", 1234),
            ("12'345", 12345),
        ] {
            assert_eq!(Some(expected), parse_population(Some(raw)), "population of {raw}");
        }
    }

    #[test]
    fn population_rejects_non_positive_or_non_numeric() {
        for raw in ["yes", "abc", "0", "-5", ""] {
            assert_eq!(None, parse_population(Some(raw)), "did not expect a population for {raw}");
        }
        assert_eq!(None, parse_population(None));
    }

    #[test]
    fn elevation_parses_metres() {
        for (raw, expected) in [
            ("4302", 4302.0),
            ("4302.3", 4302.3),
            ("14,115", 14115.0),
            ("1 000", 1000.0),
            ("1,234 m", 1234.0),
            ("-430", -430.0),
            ("-430 m", -430.0),
            ("-1,234", -1234.0),
            ("100-200", 100.0),
            ("- 430", 430.0),
        ] {
            let parsed = parse_elevation(Some(raw)).unwrap_or_else(|| panic!("expected an elevation for {raw}"));
            assert!((parsed - expected).abs() < 1e-9, "elevation of {raw} was {parsed}");
        }
    }

    #[test]
    fn elevation_converts_feet_to_metres() {
        for (raw, expected) in [("14115 ft", 4302.252), ("1000 ft", 304.8), ("500 feet", 152.4), ("3000'", 914.4)] {
            let parsed = parse_elevation(Some(raw)).unwrap();
            assert!((parsed - expected).abs() < 1e-3, "feet must be converted to metres for {raw}");
        }
    }

    #[test]
    fn elevation_rejects_non_numeric() {
        for raw in ["yes", "abc", ""] {
            assert_eq!(None, parse_elevation(Some(raw)));
        }
        assert_eq!(None, parse_elevation(None));
    }
}
