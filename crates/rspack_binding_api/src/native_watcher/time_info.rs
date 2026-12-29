use std::{cell::RefCell, rc::Rc};

use napi::{Env, Property, bindgen_prelude::*};
use rspack_watcher::{TimeInfoEntries, TimeInfoEntry};
use rustc_hash::FxHashSet;

// Only the owning JS thread touches this cache. Keep a private JS array so
// mutating a returned table cannot change another snapshot's paths.
struct PathColumn {
  layout: Vec<(String, bool)>,
  materialize: FunctionRef<Float64Array, Object<'static>>,
}

#[derive(Default)]
pub(super) struct PathCache(RefCell<Option<Rc<PathColumn>>>);

impl PathColumn {
  fn matches(&self, rows: &TimeInfoEntries) -> bool {
    self.layout.len() == rows.len()
      && self
        .layout
        .iter()
        .zip(rows)
        .all(|((path, missing), (next, entry))| {
          path == next && *missing == matches!(entry, TimeInfoEntry::Null)
        })
  }

  fn new(env: &Env, rows: TimeInfoEntries) -> napi::Result<Self> {
    let layout: Vec<_> = rows
      .into_iter()
      .map(|(path, entry)| (path, matches!(entry, TimeInfoEntry::Null)))
      .collect();
    let mut paths = Vec::with_capacity(layout.len());
    let mut missing = FxHashSet::default();
    // A later discovery wins over an earlier miss for the same path.
    for (path, absent) in &layout {
      if *absent {
        missing.insert(path.as_str());
      } else {
        missing.remove(path.as_str());
        paths.push(path.as_str());
      }
    }
    paths.extend(
      layout
        .iter()
        .filter(|(path, absent)| *absent && missing.contains(path.as_str()))
        .map(|(path, _)| path.as_str()),
    );
    // Compile only on a layout change. The closure owns only the private
    // array of JS strings. No user paths are interpolated into the script.
    let bind_paths: Function<Vec<&str>, Function<Float64Array, Object<'static>>> =
      env.run_script(include_str!("time_info.js"))?;
    let materialize = bind_paths.call(paths)?.create_ref()?;
    Ok(Self {
      layout,
      materialize,
    })
  }
}

impl PathCache {
  fn clear(&self) {
    self.0.take();
  }

  fn intern(&self, env: &Env, rows: TimeInfoEntries) -> napi::Result<Rc<PathColumn>> {
    if let Some(column) = self.0.borrow().as_ref()
      && column.matches(&rows)
    {
      return Ok(Rc::clone(column));
    }
    let column = Rc::new(PathColumn::new(env, rows)?);
    self.0.replace(Some(Rc::clone(&column)));
    Ok(column)
  }
}

pub(super) fn cache_time_info_table<'env>(
  env: &'env Env,
  mut this: This<'env>,
  name: &str,
  rows: TimeInfoEntries,
  cache: Option<&PathCache>,
) -> napi::Result<Object<'env>> {
  let value = if rows.is_empty() {
    if let Some(cache) = cache {
      cache.clear();
    }
    let mut table = Object::new(env)?;
    table.set_named_property("entries", env.create_array(0)?)?;
    table.set_named_property("missing", env.create_array(0)?)?;
    table
  } else {
    let times = pack_times(&rows);
    let column = match cache {
      Some(cache) => cache.intern(env, rows)?,
      None => Rc::new(PathColumn::new(env, rows)?),
    };
    column
      .materialize
      .borrow_back(env)?
      .call(Float64Array::new(times))?
  };
  this.define_properties(&[Property::new()
    .with_utf8_name(name)?
    .with_value(&value)
    .with_property_attributes(PropertyAttributes::Enumerable)])?;
  Ok(value)
}

// Missing paths occupy the tail of the path column and need no numbers.
// All real timestamps are unsigned. Negative slots encode absent fields.
fn pack_times(rows: &TimeInfoEntries) -> Vec<f64> {
  let mut times = Vec::new();
  for (_, entry) in rows {
    let values = match entry {
      TimeInfoEntry::Entry {
        safe_time,
        timestamp,
        accuracy,
      } => [*safe_time as f64, *timestamp as f64, *accuracy as f64],
      TimeInfoEntry::OnlySafeTimeEntry { safe_time } => [*safe_time as f64, -1., -1.],
      TimeInfoEntry::ExistenceOnlyTimeEntry => [-1.; 3],
      TimeInfoEntry::Null => continue,
    };
    times.extend(values);
  }
  times
}
