pub use real_tracing::{
  Level,
  level_filters::{LevelFilter, STATIC_MAX_LEVEL},
};

/// Returns the numeric ordering of a [`Level`] (1 = trace, 5 = error).
#[doc(hidden)]
#[inline]
pub fn level_to_u8(level: Level) -> u8 {
  if level == Level::TRACE {
    1
  } else if level == Level::DEBUG {
    2
  } else if level == Level::INFO {
    3
  } else if level == Level::WARN {
    4
  } else {
    5
  }
}

#[inline]
pub(crate) fn level_from_u8(level: u8) -> Level {
  match level {
    1 => Level::TRACE,
    2 => Level::DEBUG,
    3 => Level::INFO,
    4 => Level::WARN,
    _ => Level::ERROR,
  }
}
