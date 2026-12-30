use std::{
  cell::Cell,
  fmt,
  sync::{Arc, LazyLock},
};

use anyhow::{Context, Result, bail, ensure};
use swc_next_plugin_runtime::{
  BaseInstance, FunctionIndex, Instance, PLUGIN_OPTIONS_IMPORT_MODULE, PLUGIN_OPTIONS_IMPORT_NAME,
  TrustedInstance, Value, instantiation,
};
use thread_local::ThreadLocal;
use wasmtime::{Caller, Engine, Extern, Func, Linker, Memory, Module, Store, Val, ValType};

use super::plugins::PluginChain;

type PluginOptions = Arc<[String]>;

static LINKER: LazyLock<Result<Linker<PluginOptions>>> = LazyLock::new(|| {
  let engine = Engine::new(&wasmtime::Config::new())?;
  let mut linker = Linker::new(&engine);
  linker.func_wrap(
    PLUGIN_OPTIONS_IMPORT_MODULE,
    PLUGIN_OPTIONS_IMPORT_NAME,
    |caller: Caller<'_, PluginOptions>, index: u32| {
      plugin_options(caller, index).map_err(wasmtime::Error::from_anyhow)
    },
  )?;
  Ok(linker)
});

fn plugin_options(mut caller: Caller<'_, PluginOptions>, index: u32) -> Result<u64> {
  let options = Arc::clone(caller.data());
  let bytes = options
    .get(index as usize)
    .context("unknown Wasm plugin options index")?
    .as_bytes();
  let len = u32::try_from(bytes.len()).context("Wasm plugin options exceed ABI limits")?;
  ensure!(
    len <= i32::MAX as u32,
    "Wasm plugin options exceed ABI limits"
  );

  let alloc = caller
    .get_export("swc_provider_heap_alloc")
    .and_then(Extern::into_func)
    .context("missing Wasm plugin options allocator")?
    .typed::<(u32, u32), u32>(&caller)?;
  let pointer = alloc.call(&mut caller, (len.max(1), 1))?;
  ensure!(pointer != 0, "Wasm plugin options allocation failed");
  let memory = caller
    .get_export("memory")
    .and_then(Extern::into_memory)
    .context("missing Wasm plugin memory")?;
  memory.write(&mut caller, pointer as usize, bytes)?;
  Ok(u64::from(pointer) | (u64::from(len) << 32))
}

pub(super) struct CompiledModule {
  module: Module,
  plugin_exports: Vec<String>,
  options: PluginOptions,
  // Keep instances local to both the worker and this revision of the plugin chain.
  instances: ThreadLocal<Cell<Option<Instance<WasmtimeInstance>>>>,
}

impl fmt::Debug for CompiledModule {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CompiledModule")
      .field("plugin_exports", &self.plugin_exports)
      .finish_non_exhaustive()
  }
}

fn linker() -> Result<&'static Linker<PluginOptions>> {
  LINKER
    .as_ref()
    .map_err(|error| anyhow::anyhow!("{error:#}"))
}

impl CompiledModule {
  pub(super) fn new(
    chain: PluginChain<'_>,
    options: Vec<String>,
    #[cfg_attr(not(unix), allow(unused_variables))] cache_root: Option<&str>,
  ) -> Result<Self> {
    let engine = linker()?.engine();
    #[cfg(unix)]
    let (module, plugin_exports) = super::cache::load_or_compile(engine, &chain, cache_root)?;
    #[cfg(not(unix))]
    let (module, plugin_exports) = {
      let linked = chain.link()?;
      (
        Module::from_binary(engine, &linked.wasm)?,
        linked.plugin_exports,
      )
    };
    Ok(Self {
      module,
      plugin_exports,
      options: options.into(),
      instances: ThreadLocal::new(),
    })
  }

  pub(super) fn with_instance(
    &self,
    transform: impl FnOnce(&Instance<WasmtimeInstance>) -> rspack_error::Result<()>,
  ) -> rspack_error::Result<()> {
    let slot = self.instances.get_or_default();
    let guest = match slot.take() {
      Some(guest) => guest,
      None => self
        .instantiate()
        .context("instantiating SWC Next Wasm plugins")?,
    };
    transform(&guest)?;
    // Dropping the AST handle inside the callback can itself fail in the guest.
    if guest.is_usable() {
      slot.set(Some(guest));
    }
    Ok(())
  }

  fn instantiate(&self) -> Result<Instance<WasmtimeInstance>> {
    let mut store = Store::new(self.module.engine(), Arc::clone(&self.options));
    let instance = linker()?.instantiate(&mut store, &self.module)?;
    let memory = instance
      .get_memory(&mut store, "memory")
      .context("missing Wasm plugin memory")?;
    let mut base = WasmtimeInstance {
      instance,
      store,
      memory,
      functions: Vec::new(),
      plugin_count: self.plugin_exports.len(),
    };
    for export in &self.plugin_exports {
      base.function(export)?;
    }
    // SAFETY: This fresh instance comes from the runtime's relinker and uses
    // its options import, export order, and bounds-checked Wasmtime memory.
    instantiation(unsafe { TrustedInstance::new(base) })
  }
}

pub(super) struct WasmtimeInstance {
  instance: wasmtime::Instance,
  store: Store<PluginOptions>,
  memory: Memory,
  functions: Vec<(Func, Option<Val>)>,
  plugin_count: usize,
}

impl BaseInstance for WasmtimeInstance {
  fn plugins(&self) -> Vec<FunctionIndex> {
    (0..self.plugin_count).map(FunctionIndex::new).collect()
  }

  fn function(&mut self, name: &str) -> Result<FunctionIndex> {
    let function = self
      .instance
      .get_func(&mut self.store, name)
      .with_context(|| format!("missing Wasm function export: {name}"))?;
    let ty = function.ty(&self.store);
    let mut results = ty.results();
    let result = match results.next() {
      None => None,
      Some(ValType::I32) => Some(Val::I32(0)),
      Some(ValType::I64) => Some(Val::I64(0)),
      Some(_) => bail!("unsupported Wasm ABI result for {name}"),
    };
    ensure!(
      results.next().is_none(),
      "multiple Wasm ABI results for {name}"
    );
    let index = FunctionIndex::new(self.functions.len());
    self.functions.push((function, result));
    Ok(index)
  }

  fn read_memory_buffer(&self, offset: u32, buf: &mut [u8]) -> Result<()> {
    Ok(self.memory.read(&self.store, offset as usize, buf)?)
  }

  fn write_memory_buffer(&mut self, offset: u32, bytes: &[u8]) -> Result<()> {
    Ok(self.memory.write(&mut self.store, offset as usize, bytes)?)
  }

  fn call_function(&mut self, index: FunctionIndex, args: &[Value]) -> Result<Option<Value>> {
    let (function, mut result) = self
      .functions
      .get(index.index())
      .copied()
      .context("unknown Wasm function index")?;
    let args = args
      .iter()
      .map(|arg| match *arg {
        Value::I32(value) => Val::I32(value as i32),
        Value::I64(value) => Val::I64(value as i64),
      })
      .collect::<Vec<_>>();
    function.call(&mut self.store, &args, result.as_mut_slice())?;
    match result {
      None => Ok(None),
      Some(Val::I32(value)) => Ok(Some(Value::I32(value as u32))),
      Some(Val::I64(value)) => Ok(Some(Value::I64(value as u64))),
      Some(_) => bail!("unsupported Wasm ABI result"),
    }
  }
}
