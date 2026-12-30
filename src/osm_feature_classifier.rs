//! The icon, color, category and base score of a feature, from its tags.

use planetiler_core::reader::with_tags::WithTags;

use crate::street_index;

pub const DEFAULT_BASE_SCORE: f64 = 0.25;

macro_rules! categories {
    ($($name:ident = ($icon:expr, $color:expr, $category:expr, $base:expr, $elevation:expr)),* $(,)?) => {
        /// What a feature is shown as and how notable that kind of feature is.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Category { $($name),* }

        impl Category {
            /// Every category, in declaration order.
            #[cfg(test)]
            pub const ALL: &[Category] = &[$(Category::$name),*];

            fn row(self) -> (&'static str, &'static str, &'static str, f64, f64) {
                match self { $(Category::$name => ($icon, $color, $category, $base, $elevation)),* }
            }
        }
    };
}

categories! {
    NatureReserve = ("icon-leaf", "#008000", "Other", 0.80, 0.0),
    ProtectedNode = ("icon-leaf", "#008000", "Other", DEFAULT_BASE_SCORE, 0.0),
    RouteHiking = ("icon-hike", "black", "Hiking", DEFAULT_BASE_SCORE, 0.0),
    RouteBicycle = ("icon-bike", "black", "Bicycle", DEFAULT_BASE_SCORE, 0.0),
    Route4x4 = ("icon-four-by-four", "black", "4x4", DEFAULT_BASE_SCORE, 0.0),
    HistoricRuins = ("icon-ruins", "#666666", "Historic", 0.55, 0.0),
    HistoricArchaeological = ("icon-archaeological", "#666666", "Historic", 0.55, 0.0),
    HistoricMemorial = ("icon-memorial", "#666666", "Historic", 0.55, 0.0),
    HistoricTomb = ("icon-cave", "black", "Natural", 0.55, 0.0),
    Picnic = ("icon-picnic", "#734a08", "Camping", DEFAULT_BASE_SCORE, 0.0),
    NaturalCave = ("icon-cave", "black", "Natural", 0.30, 0.0),
    NaturalSpring = ("icon-tint", "#1e80e3", "Water", 0.30, 0.0),
    NaturalTree = ("icon-tree", "#008000", "Natural", DEFAULT_BASE_SCORE, 0.0),
    NaturalFlowers = ("icon-flowers", "#008000", "Natural", DEFAULT_BASE_SCORE, 0.0),
    NaturalWaterhole = ("icon-waterhole", "#1e80e3", "Water", DEFAULT_BASE_SCORE, 0.0),
    Peak = ("icon-peak", "black", "Natural", 0.30, 0.55),
    WaterBody = ("icon-tint", "#1e80e3", "Water", DEFAULT_BASE_SCORE, 0.0),
    ManMadeWaterWell = ("icon-water-well", "#1e80e3", "Water", DEFAULT_BASE_SCORE, 0.0),
    ManMadeCistern = ("icon-cistern", "#1e80e3", "Water", DEFAULT_BASE_SCORE, 0.0),
    Waterfall = ("icon-waterfall", "#1e80e3", "Water", 0.30, 0.0),
    WaterwayRelation = ("icon-river", "#1e80e3", "Water", DEFAULT_BASE_SCORE, 0.0),
    PlaceCity = ("icon-home", "black", "Other", 1.00, 0.0),
    PlaceTown = ("icon-home", "black", "Other", 0.80, 0.0),
    PlaceVillage = ("icon-home", "black", "Other", 0.55, 0.0),
    PlaceHamlet = ("icon-home", "black", "Other", 0.35, 0.0),
    PlaceOther = ("icon-home", "black", "Other", 0.45, 0.0),
    PlaceBlank = ("icon-home", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    Viewpoint = ("icon-viewpoint", "#008000", "Viewpoint", 0.55, 0.0),
    CampSite = ("icon-campsite", "#734a08", "Camping", DEFAULT_BASE_SCORE, 0.0),
    Attraction = ("icon-star", "#ffb800", "Other", 0.55, 0.0),
    Artwork = ("icon-artwork", "#ffb800", "Other", DEFAULT_BASE_SCORE, 0.0),
    AlpineHut = ("icon-alpinehut", "#734a08", "Camping", 0.55, 0.0),
    HighwayCycleway = ("icon-bike", "black", "Bicycle", DEFAULT_BASE_SCORE, 0.0),
    HighwayFoot = ("icon-hike", "black", "Hiking", DEFAULT_BASE_SCORE, 0.0),
    HighwayTrack = ("icon-four-by-four", "black", "4x4", DEFAULT_BASE_SCORE, 0.0),
    WorshipJewish = ("icon-synagogue", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    WorshipChristian = ("icon-church", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    WorshipMuslim = ("icon-mosque", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    WorshipOther = ("icon-holy-place", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    Inature = ("icon-inature", "#116C00", "Other", DEFAULT_BASE_SCORE, 0.0),
    FallbackHistoric = ("icon-search", "black", "Other", 0.55, 0.0),
    FallbackWater = ("icon-search", "black", "Other", 0.30, 0.0),
    Fallback = ("icon-search", "black", "Other", DEFAULT_BASE_SCORE, 0.0),

    NoniconGeneric = ("icon-search", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconStation = ("icon-bus-stop", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconPeak = ("icon-peak", "black", "Natural", DEFAULT_BASE_SCORE, 0.0),
    NoniconMtb = ("icon-bike", "green", "Bicycle", DEFAULT_BASE_SCORE, 0.0),
    NoniconForest = ("icon-tree", "#008000", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconWikipedia = ("icon-wikipedia-w", "black", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconBed = ("icon-bed", "#734a08", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconCafe = ("icon-cafe", "#734a08", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconRestaurant = ("icon-food", "#734a08", "Other", DEFAULT_BASE_SCORE, 0.0),
    NoniconStreet = ("icon-map-signs", "black", "Other", 0.05, 0.0),
}

impl Category {
    pub fn icon(self) -> &'static str {
        self.row().0
    }

    pub fn color(self) -> &'static str {
        self.row().1
    }

    pub fn poi_category(self) -> &'static str {
        self.row().2
    }

    pub fn base_score(self) -> f64 {
        self.row().3
    }

    pub fn elevation_weight(self) -> f64 {
        self.row().4
    }
}

/// The category a feature is shown with, decided by the first of its tags, in a fixed order, that names one.
pub fn classify(f: &dyn WithTags) -> Category {
    let boundary = f.get_string("boundary");
    if matches!(boundary.as_deref(), Some("protected_area" | "national_park")) {
        return Category::NatureReserve;
    }
    if f.has_tag_str("leisure", "nature_reserve") {
        return Category::ProtectedNode;
    }

    match f.get_string("route").as_deref() {
        Some("hiking" | "foot") => return Category::RouteHiking,
        Some("bicycle" | "mtb") => return Category::RouteBicycle,
        Some("road") if f.has_tag_str("scenic", "yes") => return Category::Route4x4,
        _ => {}
    }

    let historic = f.get_string("historic");
    match historic.as_deref() {
        Some("ruins") => return Category::HistoricRuins,
        Some("archaeological_site") => return Category::HistoricArchaeological,
        Some("memorial" | "monument") => return Category::HistoricMemorial,
        Some("tomb") => return Category::HistoricTomb,
        _ => {}
    }

    if f.has_tag_str("leisure", "picnic_table") || f.has_tag_str("tourism", "picnic_site") || f.has_tag_str("amenity", "picnic") {
        return Category::Picnic;
    }

    let natural = f.get_string("natural");
    match natural.as_deref() {
        Some("cave_entrance") => return Category::NaturalCave,
        Some("spring") => return Category::NaturalSpring,
        Some("tree") => return Category::NaturalTree,
        Some("flowers") => return Category::NaturalFlowers,
        Some("waterhole") => return Category::NaturalWaterhole,
        Some("peak" | "volcano") => return Category::Peak,
        Some("ridge" | "valley") => return Category::NoniconPeak,
        Some("water") => return Category::WaterBody,
        _ => {}
    }

    if f.has_tag_any("water", &["reservoir", "pond", "lake", "stream_pool"]) {
        return Category::WaterBody;
    }

    match f.get_string("man_made").as_deref() {
        Some("water_well") => return Category::ManMadeWaterWell,
        Some("cistern") => return Category::ManMadeCistern,
        _ => {}
    }

    let waterway = f.get_string("waterway");
    if waterway.as_deref() == Some("waterfall") {
        return Category::Waterfall;
    }

    if f.has_tag_str("type", "waterway") {
        return Category::WaterwayRelation;
    }

    if let Some(place) = f.get_string("place") {
        return place_category(&place);
    }

    match f.get_string("tourism").as_deref() {
        Some("viewpoint") => return Category::Viewpoint,
        Some("camp_site") => return Category::CampSite,
        Some("attraction") => return Category::Attraction,
        Some("artwork") => return Category::Artwork,
        Some("alpine_hut") => return Category::AlpineHut,
        _ => {}
    }

    match f.get_string("highway").as_deref() {
        Some("cycleway") => return Category::HighwayCycleway,
        Some("footway" | "path") => return Category::HighwayFoot,
        Some("track") => return Category::HighwayTrack,
        _ => {}
    }

    if f.has_tag_any("amenity", &["place_of_worship", "monastery"]) {
        return match f.get_string("religion").as_deref() {
            Some("jewish") => Category::WorshipJewish,
            Some("christian") => Category::WorshipChristian,
            Some("muslim") => Category::WorshipMuslim,
            _ => Category::WorshipOther,
        };
    }

    if f.has_tag("ref:IL:inature") {
        return Category::Inature;
    }

    if historic.is_some() {
        return Category::FallbackHistoric;
    }
    if natural.as_deref() == Some("hot_spring") || waterway.is_some() {
        return Category::FallbackWater;
    }
    Category::Fallback
}

/// The category of a place document. A feature that says what kind of place it is classifies on all of its tags,
/// so a locality on a ruin stays a ruin; a boundary has only the kind its label node lends it to go on.
pub fn classify_place(f: &dyn WithTags, place_kind: &str) -> Category {
    if f.has_tag("place") { classify(f) } else { place_category(place_kind) }
}

/// The category of a place of the given kind.
fn place_category(place_kind: &str) -> Category {
    if place_kind.trim().is_empty() {
        return Category::PlaceBlank;
    }
    match place_kind {
        "city" => Category::PlaceCity,
        "town" => Category::PlaceTown,
        "village" => Category::PlaceVillage,
        "hamlet" => Category::PlaceHamlet,
        _ => Category::PlaceOther,
    }
}

/// The category a named feature without an icon of its own is searched under, or `None` when it is not worth
/// indexing. Later tags in the list override earlier ones, and a generic feature that has a wikidata or wikipedia
/// tag is shown as a wikipedia entry.
pub fn classify_non_icon(f: &dyn WithTags) -> Option<Category> {
    let mut category = None;
    if street_index::is_street_highway(f.get_string("highway").as_deref()) {
        category = Some(Category::NoniconStreet);
    }
    if f.has_tag_str("amenity", "place_of_worship") {
        category = Some(Category::NoniconGeneric);
    }
    if f.has_tag_any("tourism", &["hotel", "hostel", "motel", "chalet", "guest_house", "bed_and_breakfast", "dormitory"]) {
        category = Some(Category::NoniconBed);
    }
    if f.has_tag("building") && !f.has_tag_any("building", &["no", "none", "No"]) {
        category = Some(Category::NoniconGeneric);
    }
    if f.has_tag_str("amenity", "cafe") {
        category = Some(Category::NoniconCafe);
    }
    if f.has_tag_str("amenity", "restaurant") {
        category = Some(Category::NoniconRestaurant);
    }
    if f.has_tag_str("railway", "station") || f.has_tag_str("aerialway", "station") {
        category = Some(Category::NoniconStation);
    }
    if f.has_tag_str("natural", "ridge") || f.has_tag_str("natural", "valley") {
        category = Some(Category::NoniconPeak);
    }
    if f.has_tag_str("landuse", "recreation_ground") && f.has_tag_str("sport", "mtb") {
        category = Some(Category::NoniconMtb);
    }
    if f.has_tag_str("landuse", "forest") {
        category = Some(Category::NoniconForest);
    }
    if category == Some(Category::NoniconGeneric) && (f.has_tag("wikidata") || f.has_tag("wikipedia")) {
        return Some(Category::NoniconWikipedia);
    }
    category
}

#[cfg(test)]
mod tests {
    use planetiler_core::tags;
    use planetiler_core::value::{Tags, Value};

    use super::*;

    fn tags_of(kv: &[&str]) -> Tags {
        let mut tags = Tags::default();
        for pair in kv.chunks(2) {
            tags.insert(pair[0].to_owned(), Value::str(pair[1]));
        }
        tags
    }

    #[test]
    fn icon_classification_is_stable() {
        let rows: &[(&str, &str, &str, &[&str])] = &[
            ("icon-leaf", "#008000", "Other", &["boundary", "protected_area"]),
            ("icon-leaf", "#008000", "Other", &["boundary", "national_park"]),
            ("icon-leaf", "#008000", "Other", &["leisure", "nature_reserve"]),
            ("icon-hike", "black", "Hiking", &["route", "hiking"]),
            ("icon-hike", "black", "Hiking", &["route", "foot"]),
            ("icon-bike", "black", "Bicycle", &["route", "bicycle"]),
            ("icon-bike", "black", "Bicycle", &["route", "mtb"]),
            ("icon-four-by-four", "black", "4x4", &["route", "road", "scenic", "yes"]),
            ("icon-search", "black", "Other", &["route", "road"]),
            ("icon-ruins", "#666666", "Historic", &["historic", "ruins"]),
            ("icon-archaeological", "#666666", "Historic", &["historic", "archaeological_site"]),
            ("icon-memorial", "#666666", "Historic", &["historic", "memorial"]),
            ("icon-memorial", "#666666", "Historic", &["historic", "monument"]),
            ("icon-cave", "black", "Natural", &["historic", "tomb"]),
            ("icon-search", "black", "Other", &["historic", "castle"]),
            ("icon-picnic", "#734a08", "Camping", &["leisure", "picnic_table"]),
            ("icon-picnic", "#734a08", "Camping", &["tourism", "picnic_site"]),
            ("icon-picnic", "#734a08", "Camping", &["amenity", "picnic"]),
            ("icon-cave", "black", "Natural", &["natural", "cave_entrance"]),
            ("icon-tint", "#1e80e3", "Water", &["natural", "spring"]),
            ("icon-tree", "#008000", "Natural", &["natural", "tree"]),
            ("icon-flowers", "#008000", "Natural", &["natural", "flowers"]),
            ("icon-waterhole", "#1e80e3", "Water", &["natural", "waterhole"]),
            ("icon-peak", "black", "Natural", &["natural", "peak"]),
            ("icon-peak", "black", "Natural", &["natural", "volcano"]),
            ("icon-peak", "black", "Natural", &["natural", "ridge"]),
            ("icon-peak", "black", "Natural", &["natural", "valley"]),
            ("icon-search", "black", "Other", &["natural", "hot_spring"]),
            ("icon-tint", "#1e80e3", "Water", &["water", "reservoir"]),
            ("icon-tint", "#1e80e3", "Water", &["water", "pond"]),
            ("icon-tint", "#1e80e3", "Water", &["water", "lake"]),
            ("icon-tint", "#1e80e3", "Water", &["water", "stream_pool"]),
            ("icon-tint", "#1e80e3", "Water", &["natural", "water"]),
            ("icon-water-well", "#1e80e3", "Water", &["man_made", "water_well"]),
            ("icon-cistern", "#1e80e3", "Water", &["man_made", "cistern"]),
            ("icon-search", "black", "Other", &["man_made", "tower"]),
            ("icon-waterfall", "#1e80e3", "Water", &["waterway", "waterfall"]),
            ("icon-river", "#1e80e3", "Water", &["type", "waterway"]),
            ("icon-search", "black", "Other", &["waterway", "stream"]),
            ("icon-home", "black", "Other", &["place", "city"]),
            ("icon-home", "black", "Other", &["place", "town"]),
            ("icon-home", "black", "Other", &["place", "village"]),
            ("icon-home", "black", "Other", &["place", "hamlet"]),
            ("icon-home", "black", "Other", &["place", "suburb"]),
            ("icon-home", "black", "Other", &["place", ""]),
            ("icon-home", "black", "Other", &["place", " "]),
            ("icon-viewpoint", "#008000", "Viewpoint", &["tourism", "viewpoint"]),
            ("icon-campsite", "#734a08", "Camping", &["tourism", "camp_site"]),
            ("icon-star", "#ffb800", "Other", &["tourism", "attraction"]),
            ("icon-artwork", "#ffb800", "Other", &["tourism", "artwork"]),
            ("icon-alpinehut", "#734a08", "Camping", &["tourism", "alpine_hut"]),
            ("icon-search", "black", "Other", &["tourism", "hotel"]),
            ("icon-bike", "black", "Bicycle", &["highway", "cycleway"]),
            ("icon-hike", "black", "Hiking", &["highway", "footway"]),
            ("icon-hike", "black", "Hiking", &["highway", "path"]),
            ("icon-four-by-four", "black", "4x4", &["highway", "track"]),
            ("icon-search", "black", "Other", &["highway", "residential"]),
            ("icon-search", "black", "Other", &["highway", "primary"]),
            ("icon-synagogue", "black", "Other", &["amenity", "place_of_worship", "religion", "jewish"]),
            ("icon-church", "black", "Other", &["amenity", "place_of_worship", "religion", "christian"]),
            ("icon-mosque", "black", "Other", &["amenity", "place_of_worship", "religion", "muslim"]),
            ("icon-holy-place", "black", "Other", &["amenity", "place_of_worship"]),
            ("icon-holy-place", "black", "Other", &["amenity", "monastery"]),
            ("icon-inature", "#116C00", "Other", &["ref:IL:inature", "1234"]),
            ("icon-search", "black", "Other", &[]),
            ("icon-leaf", "#008000", "Other", &["boundary", "national_park", "natural", "peak"]),
            ("icon-cave", "black", "Natural", &["historic", "tomb", "natural", "spring"]),
            ("icon-ruins", "#666666", "Historic", &["place", "city", "historic", "ruins"]),
            ("icon-peak", "black", "Natural", &["natural", "peak", "place", "city"]),
        ];
        for (icon, color, category, kv) in rows {
            let c = classify(&tags_of(kv));
            assert_eq!((*icon, *color, *category), (c.icon(), c.color(), c.poi_category()), "for {kv:?}");
        }
    }

    #[test]
    fn base_score_matches_legacy() {
        let rows: &[(f64, &[&str])] = &[
            (0.80, &["boundary", "national_park"]),
            (0.80, &["boundary", "protected_area"]),
            (0.25, &["leisure", "nature_reserve"]),
            (1.00, &["place", "city"]),
            (0.80, &["place", "town"]),
            (0.55, &["place", "village"]),
            (0.35, &["place", "hamlet"]),
            (0.45, &["place", "suburb"]),
            (0.25, &["place", ""]),
            (0.55, &["tourism", "viewpoint"]),
            (0.55, &["tourism", "attraction"]),
            (0.55, &["tourism", "alpine_hut"]),
            (0.55, &["historic", "castle"]),
            (0.55, &["historic", "ruins"]),
            (0.30, &["natural", "spring"]),
            (0.30, &["natural", "cave_entrance"]),
            (0.30, &["natural", "hot_spring"]),
            (0.30, &["waterway", "stream"]),
            (0.30, &["natural", "peak"]),
            (0.30, &["natural", "volcano"]),
            (0.25, &["natural", "tree"]),
            (0.25, &[]),
            (0.55, &["place", "city", "historic", "ruins"]),
            (0.30, &["natural", "spring", "place", "city"]),
            (0.80, &["boundary", "national_park", "place", "city"]),
            (0.30, &["natural", "peak", "place", "city"]),
            (0.25, &["leisure", "nature_reserve", "tourism", "viewpoint"]),
        ];
        for (expected, kv) in rows {
            assert_eq!(*expected, classify(&tags_of(kv)).base_score(), "base score for {kv:?}");
        }
    }

    #[test]
    fn non_icon_classification_is_stable() {
        let rows: &[(&str, &str, &str, &[&str])] = &[
            ("icon-search", "black", "Other", &["amenity", "place_of_worship"]),
            ("icon-search", "black", "Other", &["building", "yes"]),
            ("icon-bus-stop", "black", "Other", &["railway", "station"]),
            ("icon-bus-stop", "black", "Other", &["aerialway", "station"]),
            ("icon-bus-stop", "black", "Other", &["building", "yes", "railway", "station"]),
            ("icon-peak", "black", "Natural", &["natural", "valley"]),
            ("icon-peak", "black", "Natural", &["natural", "ridge"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "hotel"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "motel"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "hostel"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "chalet"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "guest_house"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "bed_and_breakfast"]),
            ("icon-bed", "#734a08", "Other", &["tourism", "dormitory"]),
            ("icon-cafe", "#734a08", "Other", &["amenity", "cafe"]),
            ("icon-cafe", "#734a08", "Other", &["building", "yes", "amenity", "cafe"]),
            ("icon-food", "#734a08", "Other", &["amenity", "restaurant"]),
            ("icon-food", "#734a08", "Other", &["building", "yes", "amenity", "restaurant"]),
            ("icon-bike", "green", "Bicycle", &["landuse", "recreation_ground", "sport", "mtb"]),
            ("icon-tree", "#008000", "Other", &["landuse", "forest"]),
            ("icon-wikipedia-w", "black", "Other", &["amenity", "place_of_worship", "wikidata", "Q1"]),
            ("icon-wikipedia-w", "black", "Other", &["building", "yes", "wikipedia", "en:X"]),
            ("icon-tree", "#008000", "Other", &["landuse", "forest", "wikidata", "Q1"]),
            ("icon-map-signs", "black", "Other", &["highway", "residential"]),
            ("icon-map-signs", "black", "Other", &["highway", "primary"]),
            ("icon-map-signs", "black", "Other", &["highway", "tertiary"]),
            ("icon-map-signs", "black", "Other", &["highway", "living_street"]),
            ("icon-map-signs", "black", "Other", &["highway", "pedestrian"]),
        ];
        for (icon, color, category, kv) in rows {
            let c = classify_non_icon(&tags_of(kv)).unwrap_or_else(|| panic!("no category for {kv:?}"));
            assert_eq!((*icon, *color, *category), (c.icon(), c.color(), c.poi_category()), "for {kv:?}");
        }
    }

    #[test]
    fn non_indexable_features_return_none() {
        for kv in [&[][..], &["building", "no"], &["amenity", "pharmacy"]] {
            assert_eq!(None, classify_non_icon(&tags_of(kv)), "for {kv:?}");
        }
    }

    #[test]
    fn classify_place_uses_the_lent_kind_for_a_feature_with_no_place_tag() {
        let boundary: Tags = tags! {"boundary" => "administrative", "admin_level" => "8", "name" => "נצרת"};
        assert_eq!(Category::PlaceTown, classify_place(&boundary, "town"));
    }

    #[test]
    fn classify_place_lets_a_features_own_tags_win_over_the_kind() {
        let ruin: Tags = tags! {"place" => "locality", "historic" => "archaeological_site", "name" => "חורבה"};
        assert_eq!(Category::HistoricArchaeological, classify_place(&ruin, "locality"));
    }

    #[test]
    fn classify_place_reads_the_kind_of_an_ordinary_place_node() {
        let town: Tags = tags! {"place" => "town", "name" => "נצרת"};
        assert_eq!(Category::PlaceTown, classify_place(&town, "town"));
    }

    #[test]
    fn historic_non_icon_feature_scores_via_historic_fallback_not_its_display_category() {
        let building: Tags = tags! {"building" => "yes", "historic" => "manor", "name" => "Old Manor"};
        let display = classify_non_icon(&building).unwrap();
        let scoring = classify(&building);
        assert_eq!(Category::NoniconGeneric, display);
        assert_eq!(Category::FallbackHistoric, scoring);
        assert!(scoring.base_score() > display.base_score());
    }
}
