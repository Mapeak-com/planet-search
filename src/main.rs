//! The main entry point: builds the points tiles and the Elasticsearch indices from an OSM extract.

use std::io::IsTerminal;
use std::time::Instant;

use planetiler_core::config::arguments::Arguments;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Stamps each line with the time since start as `H:MM:SS`, the way the Java build logged.
struct Elapsed(Instant);

impl FormatTime for Elapsed {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        let secs = self.0.elapsed().as_secs();
        write!(w, "{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    }
}

/// Logs one plain line per event: elapsed time, level and message, without the module path.
/// Colors are written only to a terminal, so log collectors such as CloudWatch do not show
/// the escape codes as stray `[2m` and `[0m` text.
fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .fmt_fields(planetiler_core::util::log_util::fields())
        .with_timer(Elapsed(Instant::now()))
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    planet_search::run(Arguments::from_args_or_config_file(&args)?)
}
