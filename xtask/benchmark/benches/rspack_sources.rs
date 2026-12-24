#![allow(clippy::unwrap_used)]

use criterion::criterion_main;

#[path = "groups/rspack_sources.rs"]
mod rspack_sources;

#[allow(clippy::disallowed_types)]
mod criterion_groups {
  use criterion::{Criterion, criterion_group};

  fn configure_rayon_for_benchmark(_: &mut Criterion) {
    rspack_benchmark::configure_rayon_for_benchmark();
  }

  criterion_group!(benchmark_setup, configure_rayon_for_benchmark);
  criterion_group!(
    rspack_sources_benches,
    super::rspack_sources::rspack_sources_benchmark
  );
}

use criterion_groups::{benchmark_setup, rspack_sources_benches};

criterion_main!(benchmark_setup, rspack_sources_benches);
