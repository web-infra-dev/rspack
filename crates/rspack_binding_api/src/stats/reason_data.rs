use std::borrow::Cow;

use napi::{
  bindgen_prelude::{Either3, ToNapiValue, Uint8Array, Uint16Array, Uint32Array, check_status},
  sys::{self, napi_env, napi_value},
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierMap};
use rspack_core::{
  RuntimeSpec, StatsChunk, StatsModule, StatsReasonList, StatsReasonRequest, StatsReasonViewRequest,
};
use rustc_hash::FxHashMap as HashMap;

use super::{
  CowStrWrapper, JsModuleDescriptor, JsModuleDescriptorWrapper, MODULE_DESCRIPTOR_REFS,
  to_js_module_id, with_stats_handle_scope,
};

pub(super) type ReasonIndices = Either3<Uint8Array, Uint16Array, Uint32Array>;

pub(super) fn reason_indices(values: Vec<u32>) -> ReasonIndices {
  let max = values.iter().copied().max().unwrap_or_default();
  if u8::try_from(max).is_ok() {
    Either3::A(Uint8Array::new(
      values.into_iter().map(|id| id as u8).collect(),
    ))
  } else if u16::try_from(max).is_ok() {
    Either3::B(Uint16Array::new(
      values.into_iter().map(|id| id as u16).collect(),
    ))
  } else {
    Either3::C(Uint32Array::new(values))
  }
}

#[derive(Default)]
pub(super) struct ReasonRequests {
  by_module: HashMap<(Identifier, bool), usize>,
  pub(super) lists: Vec<StatsReasonRequest>,
  pub(super) runtimes: Vec<RuntimeSpec>,
  pub(super) view_count: usize,
  // The module table consumes these in depth-first conversion order and stores
  // them by module row, since the same snapshot can have several reason views.
  pub(super) module_views: Vec<u32>,
}

impl ReasonRequests {
  pub(super) fn add_chunks(&mut self, chunks: &[StatsChunk<'_>]) {
    let mut runtime_indices = HashMap::default();
    for chunk in chunks {
      let Some(modules) = &chunk.modules else {
        continue;
      };
      let mut runtime = chunk
        .runtime
        .iter()
        .map(|name| name.as_str())
        .collect::<Vec<_>>();
      runtime.sort_unstable();
      let index = *runtime_indices.entry(runtime).or_insert_with(|| {
        let index = self.runtimes.len();
        self.runtimes.push(chunk.runtime.clone());
        index
      });
      self.add_list(modules, Some(index));
    }
  }

  pub(super) fn add_list(&mut self, modules: &[StatsModule<'_>], runtime: Option<usize>) {
    for module in modules {
      let view = self.view(module, runtime);
      self.module_views.push(view);
      if let Some(modules) = &module.modules {
        self.add_list(modules, runtime);
      }
    }
  }

  fn view(&mut self, module: &StatsModule<'_>, runtime: Option<usize>) -> u32 {
    let Some(target) = module.reason_target else {
      return 0;
    };
    let executed = module.build_time_executed;
    let list = *self.by_module.entry((target, executed)).or_insert_with(|| {
      let index = self.lists.len();
      self.lists.push(StatsReasonRequest {
        module: target,
        executed,
        views: Vec::new(),
      });
      index
    });
    let runtime = if module.reasons_depend_on_runtime {
      runtime
    } else {
      None
    };
    let views = &mut self.lists[list].views;
    if let Some(view) = views.iter().find(|view| view.runtime == runtime) {
      return view.id;
    }
    self.view_count += 1;
    let id = index(self.view_count);
    views.push(StatsReasonViewRequest { id, runtime });
    id
  }
}

#[napi(object, object_from_js = false)]
pub struct JsStatsReasonTable<'a> {
  #[napi(ts_type = "Array<JsModuleDescriptor>")]
  pub module_snapshots: Vec<ReasonSnapshotRef>,
  // Indexed by snapshot ID. The bitmap distinguishes a known zero from an absent count.
  pub origin_chunk_counts: Uint32Array,
  pub origin_chunk_count_words: Uint32Array,
  #[napi(ts_type = "Array<string>")]
  pub strings: Vec<CowStrWrapper<'a>>,
  // Row offsets, with a final offset for the end of the last list.
  pub list_offsets: Uint32Array,
  // Static reason columns indexed by reason row. Zero means absent.
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub origin_ids: ReasonIndices,
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub resolved_origin_ids: ReasonIndices,
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub type_ids: ReasonIndices,
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub request_ids: ReasonIndices,
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub explanation_ids: ReasonIndices,
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub loc_ids: ReasonIndices,
  // Index these columns by view ID minus one.
  pub view_list_ids: Uint32Array,
  pub view_activity: Uint32Array,
  pub view_order: Option<Uint32Array>,
  // Activity tokens 0 and 1 are uniform. Other tokens address word token - 2.
  pub active_words: Uint32Array,
  // Order token 0 selects base order. Other tokens address row token - 1.
  #[napi(ts_type = "Uint8Array | Uint16Array | Uint32Array")]
  pub order: Option<ReasonIndices>,
}

pub struct ReasonSnapshotRef(Identifier);

impl ToNapiValue for ReasonSnapshotRef {
  unsafe fn to_napi_value(env: napi_env, value: Self) -> napi::Result<napi_value> {
    let reference = MODULE_DESCRIPTOR_REFS
      .with(|refs| refs.borrow().get(&value.0).copied())
      .ok_or_else(|| napi::Error::from_reason("Missing stats reason module snapshot"))?;
    let mut value = std::ptr::null_mut();
    check_status!(unsafe { sys::napi_get_reference_value(env, reference, &mut value) })?;
    Ok(value)
  }
}

fn index(value: usize) -> u32 {
  u32::try_from(value).expect("packed stats reasons exceed u32")
}

#[derive(Default)]
struct Tables<'a> {
  snapshot_ids: IdentifierMap<u32>,
  snapshots: Vec<ReasonSnapshotRef>,
  string_ids: HashMap<Cow<'a, str>, u32>,
}

impl<'a> Tables<'a> {
  fn snapshot(&mut self, identifier: Option<Identifier>) -> u32 {
    let Some(identifier) = identifier else {
      return 0;
    };
    *self.snapshot_ids.entry(identifier).or_insert_with(|| {
      self.snapshots.push(ReasonSnapshotRef(identifier));
      index(self.snapshots.len())
    })
  }

  fn string(&mut self, value: Option<Cow<'a, str>>) -> u32 {
    let Some(value) = value else { return 0 };
    let next = index(self.string_ids.len() + 1);
    *self.string_ids.entry(value).or_insert(next)
  }
}

pub(super) struct PackedReasons<'a> {
  pub(super) table: JsStatsReasonTable<'a>,
  seeds: Vec<Vec<JsModuleDescriptorWrapper<'a>>>,
  module_views: std::vec::IntoIter<u32>,
}

impl<'a> PackedReasons<'a> {
  pub(super) fn next_module(&mut self) -> (u32, Vec<JsModuleDescriptorWrapper<'a>>) {
    let view = self
      .module_views
      .next()
      .expect("module row has a reason view");
    let seeds = if view == 0 {
      Vec::new()
    } else {
      let list = self.table.view_list_ids[view as usize - 1] as usize;
      std::mem::take(&mut self.seeds[list])
    };
    (view, seeds)
  }
}

pub(super) fn seed_descriptors(
  env: napi_env,
  descriptors: Vec<JsModuleDescriptorWrapper<'_>>,
) -> napi::Result<()> {
  for descriptor in descriptors {
    let id = descriptor.raw().identifier.raw();
    if !MODULE_DESCRIPTOR_REFS.with(|refs| refs.borrow().contains_key(&id)) {
      with_stats_handle_scope(env, || {
        unsafe { ToNapiValue::to_napi_value(env, descriptor) }?;
        Ok(())
      })?;
    }
  }
  Ok(())
}

impl<'a> PackedReasons<'a> {
  pub(super) fn from_lists(
    lists: Vec<StatsReasonList<'a>>,
    view_count: usize,
    module_views: Vec<u32>,
    origin_chunk_count: impl Fn(Identifier) -> Option<u32>,
  ) -> Self {
    let count: usize = lists.iter().map(|list| list.reasons.len()).sum();
    let mut tables = Tables::default();
    let mut origins = Vec::with_capacity(count);
    let mut resolved_origins = Vec::with_capacity(count);
    let mut types = Vec::with_capacity(count);
    let mut requests = Vec::with_capacity(count);
    let mut explanations = Vec::with_capacity(count);
    let mut locations = Vec::with_capacity(count);
    let mut list_offsets = Vec::with_capacity(lists.len() + 1);
    let mut view_lists = vec![0; view_count];
    let mut view_activity = vec![0; view_count];
    let mut view_order = None;
    let mut active_words = Vec::new();
    let mut order = Vec::new();
    let mut seeds = Vec::with_capacity(lists.len());
    for (list_id, list) in lists.into_iter().enumerate() {
      let count = list.reasons.len();
      list_offsets.push(index(origins.len()));
      seeds.push(
        list
          .descriptors
          .into_iter()
          .map(|descriptor| {
            JsModuleDescriptor {
              identifier: descriptor.identifier.into(),
              name: CowStrWrapper::new(descriptor.name),
              id: descriptor.id.map(|id| to_js_module_id(&id)),
            }
            .into()
          })
          .collect(),
      );
      for reason in list.reasons {
        origins.push(tables.snapshot(reason.module_identifier));
        resolved_origins.push(tables.snapshot(reason.resolved_module_identifier));
        types.push(tables.string(reason.r#type.map(Cow::Borrowed)));
        requests.push(tables.string(reason.user_request.map(Cow::Borrowed)));
        explanations.push(tables.string(reason.explanation.map(Cow::Borrowed)));
        locations.push(tables.string(reason.loc.map(Cow::Owned)));
      }
      for view in list.views {
        let active_count = view
          .activity
          .iter()
          .map(|word| word.count_ones() as usize)
          .sum::<usize>();
        let activity_token = if active_count == 0 {
          0
        } else if active_count == count {
          1
        } else {
          let token = index(active_words.len() + 2);
          active_words.extend(view.activity);
          token
        };
        let order_token = if view.order.is_empty() {
          0
        } else {
          let token = index(order.len() + 1);
          order.extend(view.order);
          token
        };
        for id in view.ids {
          let offset = id as usize - 1;
          view_lists[offset] = index(list_id);
          view_activity[offset] = activity_token;
          if order_token != 0 {
            view_order.get_or_insert_with(|| vec![0; view_count])[offset] = order_token;
          }
        }
      }
    }
    list_offsets.push(index(origins.len()));

    let mut strings = vec![Cow::Borrowed(""); tables.string_ids.len()];
    for (value, id) in tables.string_ids {
      strings[id as usize - 1] = value;
    }
    let snapshot_count = tables.snapshots.len() + 1;
    let mut origin_chunk_counts = vec![0; snapshot_count];
    let mut origin_chunk_count_words = vec![0; snapshot_count.div_ceil(32)];
    for (offset, snapshot) in tables.snapshots.iter().enumerate() {
      if let Some(count) = origin_chunk_count(snapshot.0) {
        let id = offset + 1;
        origin_chunk_counts[id] = count;
        origin_chunk_count_words[id / 32] |= 1 << (id % 32);
      }
    }
    Self {
      table: JsStatsReasonTable {
        module_snapshots: tables.snapshots,
        origin_chunk_counts: Uint32Array::new(origin_chunk_counts),
        origin_chunk_count_words: Uint32Array::new(origin_chunk_count_words),
        strings: strings.into_iter().map(CowStrWrapper::new).collect(),
        list_offsets: Uint32Array::new(list_offsets),
        origin_ids: reason_indices(origins),
        resolved_origin_ids: reason_indices(resolved_origins),
        type_ids: reason_indices(types),
        request_ids: reason_indices(requests),
        explanation_ids: reason_indices(explanations),
        loc_ids: reason_indices(locations),
        view_list_ids: Uint32Array::new(view_lists),
        view_activity: Uint32Array::new(view_activity),
        view_order: view_order.map(Uint32Array::new),
        active_words: Uint32Array::new(active_words),
        order: (!order.is_empty()).then(|| reason_indices(order)),
      },
      seeds,
      module_views: module_views.into_iter(),
    }
  }
}
