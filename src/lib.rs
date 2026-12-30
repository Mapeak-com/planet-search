//! Builds the Mapeak search index in Elasticsearch and its points overlay tiles from OpenStreetMap.

pub mod bbox_document;
pub mod bulk_indexer;
pub mod container_index;
pub mod elasticsearch_helper;
pub mod min_way_id_finder;
pub mod osm_feature_classifier;
pub mod osm_names;
pub mod osm_number_parser;
pub mod place_helper;
pub mod planet_search_profile;
pub mod point_document;
pub mod point_document_factory;
pub mod prominence_calculator;
pub mod relation_info;
pub mod search_templates;
pub mod street_index;

use std::path::PathBuf;
use std::sync::Arc;

use planetiler_core::config::arguments::Arguments;
use planetiler_core::planetiler::Planetiler;
use tracing::{info, warn};

use crate::bulk_indexer::BulkIndexer;
use crate::container_index::ContainerIndex;
use crate::elasticsearch_helper::ElasticsearchClient;
use crate::planet_search_profile::{POINTS_LAYER_NAME, PlanetSearchProfile};

/// Builds the tiles and both indices, then switches the aliases onto the new indices. With `update-templates-only`
/// it only stores the search templates of this build, which updates the queries of a live index without a reindex.
/// With `skip-tiles` only the zoom arguments are overridden, collapsing the tiles to a z0 stub for an ES-only
/// reindex. Geofabrik has no whole-planet file, so `area=planet` downloads from the aws:latest s3://osm-pds mirror.
pub fn run(mut args: Arguments) -> anyhow::Result<()> {
    info!("Starting planet-search {}", option_env!("PLANET_SEARCH_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
    let points_index_alias = args.get_string("es-points-index-alias", "Elasticsearch index to populate points", "points");
    let bbox_index_alias = args.get_string("es-bbox-index-alias", "Elasticsearch index to populate bounding boxes", "bbox");
    let supported_languages: Vec<String> = args
        .get_string("languages", "Languages to support", "en,he,ru,ar,es,de")
        .split(',')
        .map(str::to_owned)
        .collect();
    let es_address = args.get_string("es-address", "Elasticsearch address", "http://localhost:9200");
    let templates_only = args.get_boolean(
        "update-templates-only",
        "Store the search templates of this build in Elasticsearch and exit, without building anything. Updates the \
         queries of a live index without a reindex",
        false,
    );
    let es_client = ElasticsearchClient::new(&es_address);
    if templates_only {
        search_templates::register(&es_client, &elasticsearch_helper::all_languages(&supported_languages))?;
        info!("Updated the search templates of {es_address}, the indices were left as they are");
        return Ok(());
    }
    let skip_tiles = args.get_boolean(
        "skip-tiles",
        "Collapse tile output to z0 (near-instant archive) to speed up an ES-only reindex; map tiles become a stub. \
         Default false — leave off when tiles are needed.",
        false,
    );
    if skip_tiles {
        warn!(
            "skip-tiles=true: collapsing tile output to z0. The ES search index is built normally; the .pmtiles \
             archive will be a stub. Do NOT use for a build whose map tiles are consumed (client / production map)."
        );
        args = Arguments::of_pairs([("maxzoom", "0"), ("render_maxzoom", "0")]).or_else(args);
    }
    let external_file_path = args.get_string("external-file-path", "External file path", "");
    let area = args.get_string("area", "geofabrik area to download", "israel-and-palestine");
    let mut planetiler = Planetiler::create(args)?;

    let bulk_indexer = BulkIndexer::new(es_client.clone());
    let container_index = Arc::new(ContainerIndex::load(es_client.clone(), bbox_index_alias.clone()));
    let context = Arc::new(elasticsearch_helper::init_run(
        es_client,
        bulk_indexer,
        &points_index_alias,
        &bbox_index_alias,
        supported_languages,
        container_index,
    )?);
    let profile = PlanetSearchProfile::new(planetiler.config().clone(), context.clone());
    planetiler.set_profile(profile);
    let osm_source_url = if area == "planet" { "aws:latest".to_owned() } else { format!("geofabrik:{area}") };
    let default_osm_path: PathBuf = ["data", "sources", &format!("{area}.osm.pbf")].iter().collect();
    planetiler.add_osm_source_with_url("osm", default_osm_path, Some(&osm_source_url))?;
    if !external_file_path.is_empty() {
        planetiler.add_geojson_source("external", PathBuf::from(&external_file_path), None)?;
    }
    let output: PathBuf = ["data", "target", &format!("{POINTS_LAYER_NAME}.pmtiles")].iter().collect();
    planetiler.overwrite_output(output)?;
    planetiler.run()?;

    info!("Finalizing the run: writing remaining docs, registerting templates and switching indexes");
    elasticsearch_helper::finalize_run(&context)
}
