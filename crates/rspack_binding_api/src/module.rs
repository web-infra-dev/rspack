#![allow(deprecated)]
use std::{
  any::TypeId,
  cell::{Cell, RefCell},
  ptr::NonNull,
  rc::Rc,
  sync::{Arc, Weak},
};

use napi::JsString;
use napi_derive::napi;
use rspack_collections::Identifier;
use rspack_core::{
  BindingCell, BuildMeta, BuildMetaDefaultObject, BuildMetaExportsType, Compilation, CompilationId,
  CompilerId, Context, FactoryMeta, LibIdentOptions, Module as _, ModuleIdentifier, NormalModule,
  RuntimeModuleCommon, RuntimeModuleStage, SourceType, rspack_sources::Source,
};
use rspack_napi::{OneShotRef, WeakRef, napi::bindgen_prelude::*, string::JsStringExt};
use rspack_plugin_runtime::RuntimeModuleFromJs;

use crate::{
  COMPILER_REFERENCES,
  asset::AssetInfo,
  async_dependency_block::AsyncDependenciesBlockWrapper,
  build_info::BuildInfo,
  chunk::ChunkWrapper,
  codegen_result::JsCodegenerationResults,
  compiler_scoped_tsfn::CompilerScopedTsFnHandle,
  dependency::DependencyWrapper,
  module_bridge,
  source::{JsSourceFromJs, JsSourceToJs, JsSourceWithLazyMap},
  symbols,
};

#[napi(object)]
pub struct JsLibIdentOptions {
  pub context: String,
}

#[derive(Default)]
#[napi(object)]
pub struct JsFactoryMeta {
  pub side_effect_free: Option<bool>,
}

impl From<JsFactoryMeta> for FactoryMeta {
  fn from(value: JsFactoryMeta) -> Self {
    Self {
      side_effect_free: value.side_effect_free,
    }
  }
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_identifier<'env>(env: &'env Env, module: Object<'env>) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  env.create_string(module.identifier.as_str())
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_type<'env>(env: &'env Env, module: Object<'env>) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| env.create_string(module.module_type().as_str()))
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_context(module: Object<'_>) -> napi::Result<Either<String, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| {
    Ok(match module.get_context() {
      Some(ctx) => Either::A(ctx.to_string()),
      None => Either::B(()),
    })
  })
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_layer(module: Object<'_>) -> napi::Result<Either<String, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| {
    Ok(match module.get_layer() {
      Some(layer) => Either::A(layer.to_owned()),
      None => Either::B(()),
    })
  })
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_use_source_map(module: Object<'_>) -> napi::Result<bool> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| Ok(module.get_source_map_kind().source_map()))
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_use_simple_source_map(module: Object<'_>) -> napi::Result<bool> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| Ok(module.get_source_map_kind().simple_source_map()))
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_factory_meta(module: Object<'_>) -> napi::Result<JsFactoryMeta> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_local_ref(|module| {
    Ok(match module.as_normal_module() {
      Some(normal_module) => match normal_module.factory_meta() {
        Some(meta) => JsFactoryMeta {
          side_effect_free: meta.side_effect_free,
        },
        None => JsFactoryMeta {
          side_effect_free: None,
        },
      },
      None => JsFactoryMeta {
        side_effect_free: None,
      },
    })
  })
}

#[napi(ts_args_type = "module: Module, factoryMeta: JsFactoryMeta")]
pub fn module_set_factory_meta(
  module: Object<'_>,
  factory_meta: JsFactoryMeta,
) -> napi::Result<()> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  // napi-rs converts all arguments before we acquire mutable core access.
  module.with_mut(|module| {
    module.set_factory_meta(factory_meta.into());
    Ok(())
  })
}

#[napi(ts_args_type = "module: Module", ts_return_type = "BuildInfo")]
pub fn module_get_build_info<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> napi::Result<Object<'env>> {
  let reference = unsafe { module_bridge::retain_handle(env.raw(), module.raw())? };
  get_or_create_build_info(env, module, &reference, true)
}

fn get_or_create_build_info<'env>(
  env: &'env Env,
  mut module: Object<'env>,
  reference: &Rc<ModuleHandle>,
  load_extras: bool,
) -> napi::Result<Object<'env>> {
  let raw_env = env.raw();
  if let Some(r) = &*reference.build_info_ref.borrow() {
    return r.as_object(env);
  }
  let mut build_info = BuildInfo::new(reference, load_extras).get_jsobject(env)?;
  module.set_property(
    env.symbol_for(symbols::MODULE_BUILD_INFO_SYMBOL)?,
    build_info,
  )?;
  let r = WeakRef::new(raw_env, &mut build_info)?;
  let result = r.as_object(env);
  *reference.build_info_ref.borrow_mut() = Some(r);
  result
}

/// Access only the JS-owned custom fields. The module is owned by its loader
/// worker and may not be present in the graph on this thread.
#[napi(ts_return_type = "BuildInfo | undefined")]
pub fn get_loader_build_info<'env>(
  env: &'env Env,
  compilation_id: u32,
  identifier: String,
  create: bool,
) -> napi::Result<Option<Object<'env>>> {
  let compiler_id = crate::with_compilation(CompilationId(compilation_id), |compilation| {
    Ok(compilation.compiler_id())
  })?;
  let identifier = ModuleIdentifier::from(identifier);
  let module = match module_bridge::cached_module(env, compiler_id, identifier)? {
    Some(module) => module,
    None if create => {
      ModuleObject::from_identifier(compiler_id, identifier, TypeId::of::<NormalModule>())
        .into_jsobject(env)?
    }
    None => return Ok(None),
  };
  let reference = unsafe { module_bridge::retain_handle(env.raw(), module.raw())? };
  if create {
    get_or_create_build_info(env, module, &reference, false).map(Some)
  } else {
    reference
      .build_info_ref
      .borrow()
      .as_ref()
      .map(|build_info| build_info.as_object(env))
      .transpose()
  }
}

#[napi(ts_args_type = "module: Module, value: BuildInfo")]
pub fn module_set_build_info(
  env: &Env,
  module: Object<'_>,
  input_object: Object<'_>,
) -> napi::Result<()> {
  let mut this = module;
  let raw_env = env.raw();
  let reference = unsafe { module_bridge::retain_handle(raw_env, this.raw())? };
  let new_build_info = BuildInfo::new(&reference, true);
  let mut new_instance = new_build_info.get_jsobject(env)?;

  let names = input_object.get_all_property_names(
    napi::KeyCollectionMode::OwnOnly,
    napi::KeyFilter::AllProperties,
    napi::KeyConversion::KeepNumbers,
  )?;
  let names = Array::from_unknown(names.to_unknown())?;
  for index in 0..names.len() {
    if let Some(name) = names.get::<Unknown>(index)? {
      let name_clone = Object::from_raw(env.raw(), name.raw());
      let name_str = name_clone.coerce_to_string()?.into_string();
      // known build info properties
      if name_str != "assets" {
        let value = input_object.get_property::<Unknown, Unknown>(name)?;
        new_instance.set_property::<Unknown, Unknown>(name, value)?;
      }
    }
  }

  this.set_property(
    env.symbol_for(symbols::MODULE_BUILD_INFO_SYMBOL)?,
    new_instance,
  )?;
  *reference.build_info_ref.borrow_mut() = Some(WeakRef::new(raw_env, &mut new_instance)?);
  Ok(())
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_readable_identifier(module: Object<'_>) -> Result<String> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.readable_identifier()
}

#[napi(
  ts_args_type = "module: Module",
  ts_return_type = "JsSourceWithLazyMap | undefined"
)]
pub fn module_get_original_source<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> Result<Either<Unknown<'env>, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.original_source(env)
}

#[napi(ts_args_type = "module: Module")]
pub fn module_get_name_for_condition(module: Object<'_>) -> Result<Either<String, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.name_for_condition()
}

#[napi(
  ts_args_type = "module: Module",
  ts_return_type = "AsyncDependenciesBlock[]"
)]
pub fn module_get_blocks(module: Object<'_>) -> Result<Vec<AsyncDependenciesBlockWrapper>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.blocks()
}

#[napi(ts_args_type = "module: Module", ts_return_type = "Dependency[]")]
pub fn module_get_dependencies(module: Object<'_>) -> Result<Vec<DependencyWrapper>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.dependencies()
}

#[napi(ts_args_type = "module: Module, ty?: string | null")]
pub fn module_size(module: Object<'_>, ty: Option<String>) -> Result<f64> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.size(ty)
}

#[napi(ts_args_type = "module: Module, options: JsLibIdentOptions")]
pub fn module_lib_ident<'env>(
  env: &'env Env,
  module: Object<'env>,
  options: JsLibIdentOptions,
) -> Result<Option<JsString<'env>>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.lib_ident(env, options)
}

#[napi(
  ts_args_type = "module: Module, filename: string, source: JsSourceFromJs, assetInfo?: AssetInfo | null"
)]
pub fn module_emit_file(
  env: &Env,
  module: Object<'_>,
  filename: String,
  source: JsSourceFromJs,
  info: Option<Object<'_>>,
) -> Result<()> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.emit_file(env, filename, source, info)
}

#[napi(ts_args_type = "module: Module")]
pub fn revoke_worker_module(module: Object<'_>) -> Result<()> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  if module.worker {
    module.revoke_direct_access();
  }
  Ok(())
}

struct OriginalSourceNapiRef {
  // Only retain a weak pointer for identity comparison. Holding another BoxSource here would
  // increment its Arc strong count and keep the native source alive after the Module replaces it.
  // The Weak pointer lets the Source and its owned buffers drop with the Module while also keeping
  // the old Arc allocation unavailable for pointer reuse, so identity comparisons remain reliable.
  related_source: Weak<dyn Source>,
  // Keep the converted JavaScript object alive and return that exact object on cache hits. The
  // reference is replaced on the next call after `module.source()` points to a different Source.
  napi_ref: OneShotRef,
}

#[derive(Clone, Copy, Debug)]
struct ModulePointer {
  ptr: NonNull<dyn rspack_core::Module>,
  writable: bool,
}

pub struct ModuleHandle {
  pub(crate) identifier: ModuleIdentifier,
  pointer: Cell<Option<ModulePointer>>,
  pub(crate) compiler_id: CompilerId,
  pub(crate) type_id: TypeId,
  pub(crate) worker: bool,
  worker_context: RefCell<Option<Context>>,
  original_source_ref: RefCell<Option<OriginalSourceNapiRef>>,
  build_info_ref: RefCell<Option<WeakRef>>,
}

impl ModuleHandle {
  pub(crate) fn new(value: ModuleObject) -> Self {
    Self {
      identifier: value.identifier,
      compiler_id: value.compiler_id,
      type_id: value.type_id,
      pointer: Cell::new(value.pointer),
      worker: value.worker,
      worker_context: RefCell::new(value.worker_context),
      original_source_ref: RefCell::new(None),
      build_info_ref: RefCell::new(None),
    }
  }

  pub(crate) fn set_direct_access(&self, value: &mut ModuleObject) {
    self.pointer.set(value.pointer.take());
    self.worker_context.replace(value.worker_context.take());
  }

  pub(crate) fn revoke_direct_access(&self) {
    self.pointer.set(None);
    self.worker_context.replace(None);
  }

  pub(crate) fn worker_module_unavailable() -> napi::Error {
    napi::Error::from_reason("Worker Module is unavailable after its loader task has completed")
  }

  // The receiver is rooted by the active N-API callback's handle scope.
  pub(crate) unsafe fn from_napi_ref<'a>(
    env: sys::napi_env,
    value: sys::napi_value,
  ) -> Result<&'a Self> {
    unsafe { module_bridge::unwrap(env, value) }
  }

  fn compiler_garbage_collected_error(&self) -> napi::Error {
    napi::Error::from_reason(format!(
      "Unable to access module with id = {} now. The Compiler has been garbage collected by JavaScript.",
      self.identifier
    ))
  }

  fn module_removed_error(&self) -> napi::Error {
    napi::Error::from_reason(format!(
      "Unable to access module with id = {} now. The module have been removed on the Rust side.",
      self.identifier
    ))
  }

  pub(crate) fn with_module_by_id<R>(
    compiler_id: CompilerId,
    identifier: &ModuleIdentifier,
    f: impl FnOnce(&Compilation, &dyn rspack_core::Module) -> napi::Result<R>,
  ) -> napi::Result<R> {
    let compiler_reference = COMPILER_REFERENCES.with(|ref_cell| {
      let references = ref_cell.borrow();
      references.get(&compiler_id).cloned()
    });

    let Some(this) = compiler_reference
      .as_ref()
      .and_then(|compiler_reference| compiler_reference.get())
    else {
      return Err(napi::Error::from_reason(format!(
        "Unable to access module with id = {} now. The Compiler has been garbage collected by JavaScript.",
        identifier
      )));
    };

    let compilation = &this.compiler.compilation;
    if let Some(module) = compilation.module_by_identifier(identifier) {
      f(compilation, module.as_ref())
    } else {
      Err(napi::Error::from_reason(format!(
        "Unable to access module with id = {} now. The module have been removed on the Rust side.",
        identifier
      )))
    }
  }

  pub(crate) fn with_compilation<R>(
    &self,
    f: impl FnOnce(&Compilation) -> napi::Result<R>,
  ) -> napi::Result<R> {
    if self.worker {
      return Err(napi::Error::from_reason(
        "Compilation access is unavailable in loader workers",
      ));
    }
    let compiler_reference = COMPILER_REFERENCES.with(|ref_cell| {
      let references = ref_cell.borrow();
      references.get(&self.compiler_id).cloned()
    });

    let Some(this) = compiler_reference
      .as_ref()
      .and_then(|compiler_reference| compiler_reference.get())
    else {
      return Err(self.compiler_garbage_collected_error());
    };

    f(&this.compiler.compilation)
  }

  pub(crate) fn with_ref<R>(
    &self,
    f: impl FnOnce(&Compilation, &dyn rspack_core::Module) -> napi::Result<R>,
  ) -> napi::Result<R> {
    self.with_compilation(|compilation| {
      if let Some(module) = compilation.module_by_identifier(&self.identifier) {
        self.pointer.set(None);
        f(compilation, module.as_ref())
      } else if let Some(pointer) = self.pointer.get() {
        // SAFETY: The caller keeps the module alive until the JS invocation has finished.
        f(compilation, unsafe { pointer.ptr.as_ref() })
      } else {
        Err(self.module_removed_error())
      }
    })
  }

  pub(crate) fn with_local_ref<R>(
    &self,
    f: impl FnOnce(&dyn rspack_core::Module) -> napi::Result<R>,
  ) -> napi::Result<R> {
    if self.worker {
      return match self.pointer.get() {
        Some(pointer) => {
          // SAFETY: The loader runner keeps the module alive until the worker task
          // finishes and revokes this handle before resolving its Promise.
          f(unsafe { pointer.ptr.as_ref() })
        }
        None => Err(Self::worker_module_unavailable()),
      };
    }
    self.with_ref(|_, module| f(module))
  }

  pub(crate) fn with_mut<R>(
    &self,
    f: impl FnOnce(&mut dyn rspack_core::Module) -> napi::Result<R>,
  ) -> napi::Result<R> {
    if self.worker {
      return match self.pointer.get() {
        Some(mut pointer) if pointer.writable => {
          // SAFETY: The loader runner grants exclusive mutable access until the worker
          // task finishes and revokes this handle before resolving its Promise.
          f(unsafe { pointer.ptr.as_mut() })
        }
        _ => Err(Self::worker_module_unavailable()),
      };
    }
    let Some(mut pointer) = self.pointer.get().filter(|pointer| pointer.writable) else {
      return Err(napi::Error::from_reason(format!(
        "Unable to modify module with id = {}. Currently, you can only modify the module in the loader in Rspack.",
        self.identifier
      )));
    };
    self.with_compilation(|compilation| {
      if compilation.module_by_identifier(&self.identifier).is_some() {
        self.pointer.set(None);
        return Err(napi::Error::from_reason(format!(
          "Unable to modify module with id = {}. Currently, you can only modify the module in the loader in Rspack.",
          self.identifier
        )));
      }
      // SAFETY: The caller grants mutable access for this invocation. The
      // reference is used synchronously without calling back into JS.
      f(unsafe { pointer.ptr.as_mut() })
    })
  }
}

impl ModuleHandle {
  pub fn readable_identifier(&self) -> napi::Result<String> {
    if self.worker {
      return self.with_local_ref(|module| {
        let context = self.worker_context.borrow();
        let context = context
          .as_ref()
          .ok_or_else(Self::worker_module_unavailable)?;
        Ok(module.readable_identifier(context).to_string())
      });
    }
    self.with_ref(|compilation, module| {
      Ok(
        module
          .readable_identifier(&compilation.options.context)
          .to_string(),
      )
    })
  }

  pub fn original_source<'a>(&self, env: &'a Env) -> napi::Result<Either<Unknown<'a>, ()>> {
    if self.worker {
      return self.with_local_ref(|module| self.original_source_from_module(env, module));
    }
    self.with_compilation(|compilation| {
      if let Some(module) = compilation.module_by_identifier(&self.identifier) {
        self.pointer.set(None);
        return self.original_source_from_module(env, module.as_ref());
      }
      if let Some(pointer) = self.pointer.get() {
        return self.original_source_from_module(env, unsafe { pointer.ptr.as_ref() });
      }
      Ok(Either::B(()))
    })
  }

  fn original_source_from_module<'a>(
    &self,
    env: &'a Env,
    module: &dyn rspack_core::Module,
  ) -> napi::Result<Either<Unknown<'a>, ()>> {
    let Some(original_source) = module.source() else {
      *self.original_source_ref.borrow_mut() = None;
      return Ok(Either::B(()));
    };

    if let Some(OriginalSourceNapiRef {
      related_source,
      napi_ref,
    }) = &*self.original_source_ref.borrow()
      && (related_source.ptr_eq(&Arc::downgrade(original_source)))
    {
      return Ok(Either::A(ToNapiValue::into_unknown(napi_ref, env)?));
    }

    let binding = JsSourceWithLazyMap::to_js(env, original_source)?;
    let mut one_shot_ref = OneShotRef::new(env.raw(), binding)?;
    let result = ToNapiValue::into_unknown(&mut one_shot_ref, env)?;
    *self.original_source_ref.borrow_mut() = Some(OriginalSourceNapiRef {
      related_source: Arc::downgrade(original_source),
      napi_ref: one_shot_ref,
    });

    Ok(Either::A(result))
  }

  pub fn name_for_condition(&self) -> napi::Result<Either<String, ()>> {
    self.with_local_ref(|module| {
      Ok(match module.name_for_condition() {
        Some(s) => Either::A(s.to_string()),
        None => Either::B(()),
      })
    })
  }

  fn with_dependency_owner<R>(
    &self,
    f: impl FnOnce(&dyn rspack_core::Module, Option<CompilationId>) -> napi::Result<R>,
  ) -> napi::Result<R> {
    if self.worker {
      return self.with_local_ref(|module| f(module, None));
    }
    self.with_ref(|compilation, module| f(module, Some(compilation.id())))
  }

  pub fn blocks(&self) -> napi::Result<Vec<AsyncDependenciesBlockWrapper>> {
    self.with_dependency_owner(|module, compilation_id| {
      Ok(
        module
          .get_block_refs()
          .iter()
          .map(|block| AsyncDependenciesBlockWrapper::new(block.clone(), compilation_id))
          .collect(),
      )
    })
  }

  pub fn dependencies(&self) -> napi::Result<Vec<DependencyWrapper>> {
    self.with_dependency_owner(|module, compilation_id| {
      Ok(
        module
          .get_dependencies()
          .iter()
          .map(|dep| DependencyWrapper::new(dep.clone(), compilation_id))
          .collect(),
      )
    })
  }

  pub fn size(&self, ty: Option<String>) -> napi::Result<f64> {
    self.with_local_ref(|module| {
      let ty = ty.map(|s| SourceType::from(s.as_str()));
      Ok(module.size(ty.as_ref()))
    })
  }

  pub fn lib_ident<'a>(
    &self,
    env: &'a Env,
    options: JsLibIdentOptions,
  ) -> napi::Result<Option<JsString<'a>>> {
    self.with_local_ref(|module| {
      Ok(
        match module.lib_ident(LibIdentOptions {
          context: &options.context,
        }) {
          Some(lib_ident) => Some(env.create_string(lib_ident.as_ref())?),
          None => None,
        },
      )
    })
  }

  pub fn emit_file(
    &self,
    env: &Env,
    filename: String,
    source: JsSourceFromJs,
    object: Option<Object>,
  ) -> napi::Result<()> {
    let asset_info = match object {
      Some(object) => {
        let js_info: AssetInfo =
          unsafe { FromNapiValue::from_napi_value(env.raw(), object.raw())? };
        let info: rspack_core::AssetInfo = js_info.into();
        let info = BindingCell::from(info);
        // The asset outlives the task and is reflected in the main JS env.
        if !self.worker {
          info.reflector().set_jsobject(env, object)?;
        }
        info
      }
      None => Default::default(),
    };

    let source = source.try_into()?;
    self.with_mut(|module| {
      module.build_info_mut().assets.insert(
        filename,
        rspack_core::CompilationAsset {
          source: Some(source),
          info: asset_info,
        },
      );
      Ok(())
    })
  }
}

// The difference between ModuleObject and ModuleHandle is:
// ModuleObject maintains a cache to ensure that the corresponding instance of the same Module is unique on the JS side.
//
// This means that when transferring a Module from Rust to JS, you must use ModuleObject instead.
#[derive(Debug)]
pub struct ModuleObject {
  pub(crate) type_id: TypeId,
  pub(crate) identifier: ModuleIdentifier,
  pointer: Option<ModulePointer>,
  pub(crate) compiler_id: CompilerId,
  pub(crate) worker: bool,
  worker_context: Option<Context>,
}

unsafe impl Send for ModuleObject {}
unsafe impl Sync for ModuleObject {}

impl ModuleObject {
  pub fn with_ref(module: &dyn rspack_core::Module, compiler_id: CompilerId) -> Self {
    Self::from_identifier(compiler_id, module.identifier(), module.as_any().type_id())
  }

  fn from_identifier(
    compiler_id: CompilerId,
    identifier: ModuleIdentifier,
    type_id: TypeId,
  ) -> Self {
    Self {
      type_id,
      identifier,
      pointer: None,
      compiler_id,
      worker: false,
      worker_context: None,
    }
  }

  pub(crate) fn with_ptr(module: &dyn rspack_core::Module, compiler_id: CompilerId) -> Self {
    let mut value = Self::with_ref(module, compiler_id);
    value.pointer = Some(ModulePointer {
      ptr: NonNull::from(module),
      writable: false,
    });
    value
  }

  pub(crate) fn with_mut(module: &mut dyn rspack_core::Module, compiler_id: CompilerId) -> Self {
    let mut value = Self::with_ref(module, compiler_id);
    value.pointer = Some(ModulePointer {
      ptr: NonNull::from(module),
      writable: true,
    });
    value
  }

  pub(crate) fn with_worker_mut(
    module: &mut dyn rspack_core::Module,
    compiler_id: CompilerId,
    context: Context,
  ) -> Self {
    let mut value = Self::with_mut(module, compiler_id);
    value.worker = true;
    value.worker_context = Some(context);
    value
  }

  pub(crate) fn has_ptr(&self) -> bool {
    self.pointer.is_some()
  }

  pub(crate) fn into_jsobject(self, env: &Env) -> Result<Object<'_>> {
    module_bridge::to_jsobject(env, self)
  }

  pub fn cleanup_by_compiler_id(compiler_id: &CompilerId) {
    module_bridge::cleanup_compiler(compiler_id);
  }

  pub fn cleanup_by_module_identifiers(
    compiler_id: &CompilerId,
    revoked_modules: &[ModuleIdentifier],
  ) {
    module_bridge::cleanup_modules(compiler_id, revoked_modules);
  }

  pub fn identifier(&self) -> &ModuleIdentifier {
    &self.identifier
  }
}

impl ToNapiValue for ModuleObject {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> Result<sys::napi_value> {
    let env = unsafe { Env::from_raw(env) };
    val.into_jsobject(&env).map(|object| object.raw())
  }
}

impl FromNapiValue for ModuleObject {
  unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> Result<Self> {
    let handle = unsafe { ModuleHandle::from_napi_ref(env, value)? };
    Ok(Self {
      type_id: handle.type_id,
      identifier: handle.identifier,
      pointer: None,
      compiler_id: handle.compiler_id,
      worker: handle.worker,
      worker_context: None,
    })
  }
}

pub struct ModuleObjectRef {
  pub(crate) identifier: ModuleIdentifier,
  pub(crate) compiler_id: CompilerId,
}

impl FromNapiValue for ModuleObjectRef {
  unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> Result<Self> {
    let handle = unsafe { ModuleHandle::from_napi_ref(env, value)? };
    Ok(Self {
      identifier: handle.identifier,
      compiler_id: handle.compiler_id,
    })
  }
}

#[napi(object, object_from_js = false)]
pub struct JsExecuteModuleArg {
  pub entry: String,
  pub runtime_modules: Vec<String>,
  pub codegen_results: JsCodegenerationResults,
  pub id: u32,
}

#[derive(Default)]
#[napi(object)]
pub struct JsRuntimeModule {
  #[napi(ts_type = "JsSource")]
  pub source: Option<JsSourceToJs>,
  pub module_identifier: String,
  pub constructor_name: String,
  pub name: String,
  pub stage: u32,
  pub isolate: bool,
}

#[napi(object, object_from_js = false)]
pub struct JsRuntimeModuleArg {
  pub module: JsRuntimeModule,
  #[napi(ts_type = "Chunk")]
  pub chunk: ChunkWrapper,
}

type GenerateFn = CompilerScopedTsFnHandle<(), String>;

#[napi(object, object_to_js = false)]
pub struct JsAddingRuntimeModule {
  pub name: String,
  #[napi(ts_type = "() => String")]
  pub generator: GenerateFn,
  pub dependent_hash: bool,
  pub full_hash: bool,
  pub isolate: bool,
  pub stage: u32,
}

impl From<JsAddingRuntimeModule> for RuntimeModuleFromJs {
  fn from(value: JsAddingRuntimeModule) -> Self {
    Self {
      common: RuntimeModuleCommon {
        id: Identifier::from(value.name),
        ..Default::default()
      },
      full_hash: value.full_hash,
      dependent_hash: value.dependent_hash,
      isolate: value.isolate,
      stage: RuntimeModuleStage::from(value.stage),
      generator: Arc::new(move || {
        let generator = value.generator.clone();
        Box::pin(async move { generator.call_with_sync(()).await })
      }),
    }
  }
}

#[napi(object, object_to_js = false)]
pub struct JsBuildMeta {
  pub strict_esm_module: Option<bool>,
  pub has_top_level_await: Option<bool>,
  pub esm: Option<bool>,
  #[napi(ts_type = "undefined | 'unset' | 'default' | 'namespace' | 'flagged' | 'dynamic'")]
  pub exports_type: Option<String>,
  #[napi(ts_type = "undefined | 'false' | 'redirect' | 'redirect-warn'")]
  pub default_object: Option<String>,
  pub side_effect_free: Option<bool>,
}

impl From<JsBuildMeta> for BuildMeta {
  fn from(value: JsBuildMeta) -> Self {
    let JsBuildMeta {
      strict_esm_module,
      has_top_level_await,
      esm,
      default_object: raw_default_object,
      side_effect_free,
      exports_type: raw_exports_type,
    } = value;

    let default_object =
      raw_default_object.map(|raw_default_object| match raw_default_object.as_str() {
        "false" => BuildMetaDefaultObject::False,
        "redirect" => BuildMetaDefaultObject::Redirect,
        // Accept webpack/kebab form and the camelCase form previously written by
        // `#[serde(rename_all = "camelCase")]` on BuildMetaDefaultObject (#15010).
        "redirect-warn" | "redirectWarn" => BuildMetaDefaultObject::RedirectWarn,
        other => panic!("Unexpected buildMeta.defaultObject value: {other}"),
      });

    let exports_type = raw_exports_type
      .as_deref()
      .map_or_default(BuildMetaExportsType::from);

    BuildMeta {
      strict_esm_module,
      has_top_level_await,
      esm,
      is_css_module: None,
      need_id_in_concatenation: None,
      exports_type,
      default_object,
      side_effect_free,
    }
  }
}
