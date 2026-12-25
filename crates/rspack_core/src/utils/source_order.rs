/// Partition items by optional `source_order`:
/// items with `Some(order)` are placed in `ordered` (stably sorted ascending),
/// and items with `None` are placed in `unordered` (preserving insertion order).
#[inline]
pub fn partition_by_source_order<T>(
  items: impl IntoIterator<Item = (Option<i32>, T)>,
  ordered: &mut Vec<(i32, T)>,
  unordered: &mut Vec<T>,
) {
  ordered.clear();
  unordered.clear();
  let mut ordered_sorted = true;
  let mut last_source_order: Option<i32> = None;

  for (source_order, item) in items {
    if let Some(source_order) = source_order {
      if let Some(previous) = last_source_order
        && source_order < previous
      {
        ordered_sorted = false;
      }
      last_source_order = Some(source_order);
      ordered.push((source_order, item));
    } else {
      unordered.push(item);
    }
  }
  if !ordered_sorted {
    ordered.sort_by_key(|(source_order, _)| *source_order);
  }
}

/// Iterate items ordered by optional `source_order`:
/// items with `Some(order)` come first (stably sorted ascending),
/// followed by items with `None` in their original order.
pub fn sort_by_source_order<T>(
  items: impl IntoIterator<Item = (Option<i32>, T)>,
) -> impl Iterator<Item = T> {
  let mut ordered = Vec::new();
  let mut unordered = Vec::new();
  partition_by_source_order(items, &mut ordered, &mut unordered);
  ordered.into_iter().map(|(_, item)| item).chain(unordered)
}
