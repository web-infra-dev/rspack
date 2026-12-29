// Bound the number of tasks while leaving room to balance uneven importer
// counts. Use the same batch boundaries for dense and sparse phases.
fn batch_width(len: usize, min_len: usize) -> usize {
  let threads = rayon::current_num_threads();
  if threads == 1 {
    return len.max(1);
  }
  len.div_ceil(threads * 8).max(min_len)
}

pub(super) fn for_each_batch<T: Send>(
  rows: &mut [T],
  min_len: usize,
  run: impl Fn(usize, &mut [T]) + Sync,
) {
  let width = batch_width(rows.len(), min_len);
  if rows.len() <= width {
    run(0, rows);
    return;
  }
  rayon::in_place_scope(|scope| {
    let run = &run;
    for (i, chunk) in rows.chunks_mut(width).enumerate() {
      scope.spawn(move |_| run(i * width, chunk));
    }
  });
}

// Keep each worker's results in input order. Consumers that only need
// one pass can drain the batches without copying them into a single vector.
pub(super) fn map_batches<T: Send>(
  len: usize,
  min_len: usize,
  run: impl Fn(std::ops::Range<usize>) -> Vec<T> + Sync,
) -> Vec<Vec<T>> {
  let width = batch_width(len, min_len);
  let mut output: Vec<_> = (0..len.div_ceil(width)).map(|_| Vec::new()).collect();
  for_each_batch(&mut output, 1, |offset, batches| {
    for (i, batch) in batches.iter_mut().enumerate() {
      let start = (offset + i) * width;
      *batch = run(start..(start + width).min(len));
    }
  });
  output
}

pub(super) fn filter_map_batches<I: Sync, T: Send>(
  input: &[I],
  min_len: usize,
  map: impl Fn(&I) -> Option<T> + Sync,
) -> Vec<T> {
  if input.len() <= min_len {
    return input.iter().filter_map(map).collect();
  }
  map_batches(input.len(), min_len, |range| {
    input[range].iter().filter_map(&map).collect()
  })
  .into_iter()
  .flatten()
  .collect()
}
