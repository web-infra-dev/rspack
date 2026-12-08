use real_tracing::{Level, Metadata, Subscriber, metadata::Kind};
/// Error returned when a filter directive cannot be parsed.
pub use tracing_subscriber::filter::ParseError;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, registry::Registry};

use crate::{LevelFilter, field::EMPTY_FIELDS};

/// Filter installed for Rspack's tracing backend, backed by
/// [`tracing_subscriber::EnvFilter`].
///
/// Rspack does not create a static callsite per logging statement, so filters
/// are queried with a synthetic [`Metadata`] carrying only the level and
/// target. Directives that require span names or field values (for example
/// span-name regexes) therefore do not apply to Rspack's own events; level and
/// target directives behave exactly as they do in `EnvFilter`.
pub struct Filter {
  layered: tracing_subscriber::layer::Layered<EnvFilter, Registry>,
}

impl Filter {
  /// Parses a comma-separated filter string. An empty string defaults to
  /// `INFO`, matching the previous `EnvFilter` configuration.
  pub fn parse(filter: &str) -> Result<Self, ParseError> {
    let env = EnvFilter::builder()
      .with_default_directive(LevelFilter::INFO.into())
      .with_regex(false)
      .parse(filter)?;
    Ok(Self {
      layered: tracing_subscriber::registry().with(env),
    })
  }

  pub fn enabled(&self, level: Level, target: &str) -> bool {
    let metadata = Metadata::new(
      "",
      target,
      level,
      None,
      None,
      None,
      EMPTY_FIELDS,
      Kind::EVENT,
    );
    self.layered.enabled(&metadata)
  }

  /// The most verbose level the filter can enable, as a [`LevelFilter`].
  pub(crate) fn max_level_filter(&self) -> LevelFilter {
    self.layered.max_level_hint().unwrap_or(LevelFilter::OFF)
  }
}
