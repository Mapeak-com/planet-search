//! Helpers for reasoning about a feature's OSM name tags.

use planetiler_core::reader::with_tags::WithTags;

const ALTERNATIVE_NAME_TAGS: [&str; 5] = ["alt_name", "loc_name", "short_name", "old_name", "official_name"];

/// Whether the feature has any name we can search on, in the default or a supported language.
pub fn has_searchable_name(feature: &dyn WithTags, languages: &[String]) -> bool {
    feature.has_tag("name") || languages.iter().any(|language| feature.has_tag(&format!("name:{language}")))
}

/// The alternative names of a feature for one language, read from tags such as `alt_name` / `loc_name`. The
/// "default" language reads the unsuffixed tags; each tag may hold several `;`-separated names.
pub fn alternative_names(feature: &dyn WithTags, language: &str) -> Vec<String> {
    let suffix = if language == "default" { String::new() } else { format!(":{language}") };
    let mut names: Vec<String> = Vec::new();
    for tag in ALTERNATIVE_NAME_TAGS {
        let Some(value) = feature.get_string(&format!("{tag}{suffix}")) else {
            continue;
        };
        for name in value.split(';').map(str::trim).filter(|name| !name.is_empty()) {
            if !names.iter().any(|existing| existing == name) {
                names.push(name.to_owned());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use planetiler_core::tags;
    use planetiler_core::value::Tags;

    use super::*;

    fn languages(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn has_searchable_name_matches_default_name() {
        assert!(has_searchable_name(&tags! {"name" => "X"}, &[]));
    }

    #[test]
    fn has_searchable_name_matches_a_supported_language() {
        assert!(has_searchable_name(&tags! {"name:en" => "X"}, &languages(&["en"])));
    }

    #[test]
    fn has_searchable_name_ignores_unsupported_languages() {
        assert!(!has_searchable_name(&tags! {"name:en" => "X"}, &languages(&["he"])));
    }

    #[test]
    fn has_searchable_name_false_when_there_is_no_name() {
        assert!(!has_searchable_name(&tags! {"place" => "city"}, &languages(&["en"])));
    }

    #[test]
    fn alternative_names_reads_unsuffixed_tags_for_the_default_language() {
        let feature: Tags = tags! {"alt_name" => "A", "loc_name" => "B", "official_name" => "C"};
        assert_eq!(vec!["A", "B", "C"], alternative_names(&feature, "default"));
    }

    #[test]
    fn alternative_names_splits_trims_and_deduplicates() {
        let feature: Tags = tags! {"alt_name" => "A ; B ; A", "old_name" => "B"};
        assert_eq!(vec!["A", "B"], alternative_names(&feature, "default"));
    }

    #[test]
    fn alternative_names_reads_the_language_suffixed_tags() {
        let feature: Tags = tags! {"alt_name" => "Def", "alt_name:en" => "En"};
        assert_eq!(vec!["En"], alternative_names(&feature, "en"));
        assert!(alternative_names(&feature, "he").is_empty());
    }
}
