//! The main entry point: builds the points tiles and the Elasticsearch indices from an OSM extract.

use planetiler_core::config::arguments::Arguments;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .fmt_fields(planetiler_core::util::log_util::fields())
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    planet_search::run(Arguments::from_args_or_config_file(&args)?)
}
