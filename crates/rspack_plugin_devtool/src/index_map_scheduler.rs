use rayon::prelude::*;
use rspack_core::{
  CompilationAsset,
  rspack_sources::{IndexSourceMap, IndexSourceMapInput, MapOptions, Source},
};

use crate::has_css_extension;

pub(super) fn has_fewer_map_sources_than_workers(
  assets: &[(String, &CompilationAsset)],
  workers: usize,
) -> bool {
  assets
    .iter()
    .filter_map(|(_, asset)| asset.get_source())
    .filter(|source| {
      matches!(
        IndexSourceMapInput::new(source.as_ref()),
        IndexSourceMapInput::Streamed(_)
      )
    })
    .take(workers)
    .count()
    < workers
}

pub(super) fn collect_index_with_outlier_split(
  source: &dyn Source,
  options: &MapOptions,
  min_bytes: usize,
) -> Option<IndexSourceMap> {
  const MIN_STREAMED_PARTS: usize = 512;
  if source.size() < min_bytes {
    return IndexSourceMap::from_source(source, options);
  }
  let leaves = IndexSourceMap::section_sources(source)?;
  if leaves.len() < MIN_STREAMED_PARTS {
    return IndexMapPlan::Serial(leaves).collect(options);
  }
  let streamed: Vec<_> = leaves
    .iter()
    .filter(|input| matches!(input, IndexSourceMapInput::Streamed(_)))
    .collect();
  if streamed.len() < MIN_STREAMED_PARTS {
    return IndexMapPlan::Serial(leaves).collect(options);
  }

  let mut parts = streamed
    .into_par_iter()
    .with_min_len(16)
    .map(|input| input.collect(options))
    .collect::<Vec<_>>()
    .into_iter();
  let count = leaves.len();
  let ordered_parts = leaves.into_iter().map(|input| match input {
    IndexSourceMapInput::Generated(_) => input.collect(options),
    IndexSourceMapInput::Streamed(_) => parts.next().expect("streamed section"),
  });
  IndexSourceMap::from_parts(count, ordered_parts)
}

pub(super) fn estimate_outlier_min_bytes(
  assets: &[(String, &CompilationAsset)],
  workers: usize,
) -> usize {
  const SAMPLE_SIZE: usize = 32;
  const MIN_ASSET_BYTES: usize = 1024 * 1024;
  let stride = assets.len().div_ceil(SAMPLE_SIZE).max(1);
  let sample_bytes = assets
    .iter()
    .step_by(stride)
    .filter(|(filename, _)| !has_css_extension(filename))
    .filter_map(|(_, asset)| asset.get_source())
    .filter_map(|source| match IndexSourceMapInput::new(source.as_ref()) {
      IndexSourceMapInput::Streamed(source) => Some(source.size()),
      IndexSourceMapInput::Generated(_) => None,
    })
    .fold(0usize, usize::saturating_add);

  // Split an outlier only when it can occupy a worker for the estimated
  // duration of an average share of the whole asset workload.
  MIN_ASSET_BYTES.max(sample_bytes.saturating_mul(stride) / workers)
}

pub(super) enum IndexMapPlan<'a> {
  Serial(Vec<IndexSourceMapInput<'a>>),
  Collected(Option<IndexSourceMap>),
}

impl IndexMapPlan<'_> {
  pub(super) fn collect(self, options: &MapOptions) -> Option<IndexSourceMap> {
    match self {
      Self::Serial(leaves) => IndexSourceMap::from_parts(
        leaves.len(),
        leaves.into_iter().map(|input| input.collect(options)),
      ),
      Self::Collected(map) => map,
    }
  }
}

fn section_batch_len(leaves: &[IndexSourceMapInput<'_>], workers: usize) -> Option<usize> {
  const SAMPLE_SIZE: usize = 16;
  // Approximate nanoseconds of serial work, calibrated for a warm Rayon pool.
  const MIN_SERIAL_WORK: usize = 100_000;
  const MIN_BATCH_WORK: usize = 48_000;

  let streamed = || {
    leaves
      .iter()
      .filter(|input| matches!(input, IndexSourceMapInput::Streamed(_)))
  };
  let count = streamed().count();
  if count < 2 {
    return None;
  }
  let fallback = || (leaves.len() >= 128 && count >= 64).then_some(32);
  let stride = count.div_ceil(SAMPLE_SIZE);
  let sample = streamed().step_by(stride);
  let Some((samples, work, largest_section)) = sample.map(|input| input.work_hint()).try_fold(
    (0, 0usize, 0usize),
    |(samples, work, largest_section), hint| {
      let hint = hint?;
      let code_work = if hint.tokenize {
        hint.code_bytes.saturating_mul(2)
      } else if hint.replacements != 0 {
        hint.code_bytes / 4
      } else {
        hint.code_bytes.saturating_mul(3) / 20
      };
      let section_work = 150usize
        .saturating_add(code_work)
        .saturating_add(hint.mapping_bytes.saturating_mul(8) / 5)
        .saturating_add(hint.replacements.saturating_mul(250));
      Some((
        samples + 1,
        work.saturating_add(section_work),
        largest_section.max(section_work),
      ))
    },
  ) else {
    // Keep the previous cutoff for sources without a cheap hint.
    return fallback();
  };
  // The sampled mean cannot reliably size batches when a few sections
  // account for most of the work.
  if largest_section > work.div_ceil(samples).saturating_mul(4) {
    return fallback();
  }
  let work = work.saturating_mul(count) / samples;
  let minimum = if workers > 8 && count > 4 {
    MIN_SERIAL_WORK * 3 / 2
  } else {
    MIN_SERIAL_WORK
  };
  if work < minimum {
    return None;
  }
  let work_per_leaf = work.div_ceil(leaves.len());
  let min_len = if count <= 4 {
    1
  } else {
    MIN_BATCH_WORK.div_ceil(work_per_leaf)
  };
  (min_len <= leaves.len() / 2).then_some(min_len)
}

pub(super) fn plan_index_maps<'a>(
  assets: &[(String, &'a CompilationAsset)],
  options: &MapOptions,
  workers: usize,
) -> Vec<(usize, IndexMapPlan<'a>)> {
  let mut plans = Vec::new();
  let mut parallel = Vec::new();
  for (index, (filename, asset)) in assets.iter().enumerate() {
    if has_css_extension(filename) {
      continue;
    }
    let Some(leaves) = asset
      .get_source()
      .and_then(|source| IndexSourceMap::section_sources(source.as_ref()))
    else {
      continue;
    };
    if let Some(min_len) = section_batch_len(&leaves, workers) {
      parallel.push((index, leaves, min_len));
    } else {
      plans.push((index, IndexMapPlan::Serial(leaves)));
    }
  }

  let collect = |(index, leaves, min_len): (usize, Vec<IndexSourceMapInput<'a>>, usize)| {
    let count = leaves.len();
    let parts: Vec<_> = leaves
      .into_par_iter()
      .with_min_len(min_len)
      .map(|input| input.collect(options))
      .collect();
    (
      index,
      IndexMapPlan::Collected(IndexSourceMap::from_parts(count, parts)),
    )
  };
  if parallel.len() == 1 {
    plans.extend(parallel.into_iter().map(collect));
  } else if !parallel.is_empty() {
    plans.extend(parallel.into_par_iter().map(collect).collect::<Vec<_>>());
  }
  plans.sort_unstable_by_key(|(index, _)| *index);
  plans
}
