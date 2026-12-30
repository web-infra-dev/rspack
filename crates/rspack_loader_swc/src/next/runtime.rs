use std::{
  cell::Cell,
  fmt, fs,
  sync::{Arc, LazyLock},
};

use anyhow::{Context, Result, bail, ensure};
use once_cell::sync::OnceCell;
use swc_core::base::config::PluginConfig;
use swc_next_plugin_runtime::{
  InstantiatedWasmPlugin, PLUGIN_OPTIONS_IMPORT_MODULE, PLUGIN_OPTIONS_IMPORT_NAME, Runtime, Value,
  WasmPlugin, WasmPluginInstance, WasmPluginRuntime, compose::Prepared,
};
use thread_local::ThreadLocal;
use wasmtime::{Caller, Engine, Extern, Func, Linker, Memory, Module, Store, Val, ValType};

use super::plugins::PluginFile;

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
    i32::try_from(len).is_ok(),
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

type Guest = WasmPluginInstance<WasmtimeRuntime>;
type Transform = InstantiatedWasmPlugin<WasmtimeRuntime>;
type PluginInstance = (Guest, Vec<Transform>);

pub(super) struct CompiledModule {
  runtime: WasmPluginRuntime<WasmtimeRuntime>,
  plugins: Vec<WasmPlugin>,
  options: Vec<String>,
  // Keep instances local to both the worker and this revision of the plugin chain.
  instances: ThreadLocal<Cell<Option<PluginInstance>>>,
  trapped: Arc<ThreadLocal<Cell<bool>>>,
}

impl fmt::Debug for CompiledModule {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CompiledModule")
      .field("plugin_count", &self.plugins.len())
      .finish_non_exhaustive()
  }
}

impl CompiledModule {
  pub(super) fn new(
    files: &[PluginFile],
    configs: &[PluginConfig],
    #[cfg_attr(not(unix), allow(unused_variables))] cache_root: Option<&str>,
  ) -> Result<Self> {
    let trapped = Arc::new(ThreadLocal::new());
    let runtime = WasmPluginRuntime::new(WasmtimeRuntime {
      module: OnceCell::new(),
      #[cfg(unix)]
      cache_root: cache_root.map(str::to_owned),
      trapped: Arc::clone(&trapped),
    })?;
    let mut plugins = Vec::with_capacity(configs.len());
    let mut options = Vec::with_capacity(configs.len());
    for (file, PluginConfig(name, config)) in files.iter().zip(configs) {
      let bytes =
        fs::read(&file.path).with_context(|| format!("reading SWC Next Wasm plugin {name}"))?;
      // SAFETY: Configured plugins are trusted build dependencies chosen by
      // the caller. The SWC Next SDK requires guests to preserve AST invariants.
      let plugin = unsafe { runtime.compile(&bytes) }
        .with_context(|| format!("loading SWC Next Wasm plugin {name}"))?;
      plugins.push(plugin);
      options.push(serde_json::to_string(config)?);
    }
    Ok(Self {
      runtime,
      plugins,
      options,
      instances: ThreadLocal::new(),
      trapped,
    })
  }

  pub(super) fn with_instance(
    &self,
    transform: impl FnOnce(&Guest, &[Transform]) -> rspack_error::Result<()>,
  ) -> rspack_error::Result<()> {
    let slot = self.instances.get_or_default();
    let (guest, transforms) = match slot.take() {
      Some(guest) => guest,
      None => self
        .runtime
        .instantiation(&self.plugins, self.options.clone())
        .context("instantiating SWC Next Wasm plugins")?,
    };
    let trapped = self.trapped.get_or_default();
    trapped.set(false);
    transform(&guest, &transforms)?;
    // The runtime also calls into Wasm from AstHandle::drop, which cannot return errors.
    if !trapped.get() {
      slot.set(Some((guest, transforms)));
    }
    Ok(())
  }
}

pub(super) struct WasmtimeRuntime {
  module: OnceCell<Module>,
  #[cfg(unix)]
  cache_root: Option<String>,
  trapped: Arc<ThreadLocal<Cell<bool>>>,
}

pub(super) struct WasmtimeInstance {
  instance: wasmtime::Instance,
  store: Store<PluginOptions>,
  memory: Memory,
  id: Arc<()>,
}

// SAFETY: CompiledModule only instantiates its own immutable plugin chain.
// Each store has one instance with the fixed options import. Function handles
// are checked against that instance and Wasmtime bounds-checks memory accesses.
unsafe impl Runtime for WasmtimeRuntime {
  type Instance = WasmtimeInstance;
  type Function = (Arc<()>, Func, Option<Val>);

  fn load_plugins(
    &self,
    provider: Arc<Prepared>,
    plugins: &[WasmPlugin],
    datas: Vec<String>,
  ) -> Result<Self::Instance> {
    let linker = LINKER
      .as_ref()
      .map_err(|error| anyhow::anyhow!("{error:#}"))?;
    let module = self.module.get_or_try_init(|| -> Result<Module> {
      #[cfg(unix)]
      return super::cache::load_or_compile(
        linker.engine(),
        &provider,
        plugins,
        self.cache_root.as_deref(),
      );
      #[cfg(not(unix))]
      Ok(Module::from_binary(
        linker.engine(),
        &provider.relink(plugins)?,
      )?)
    })?;
    let mut store = Store::new(linker.engine(), datas.into());
    let instance = linker.instantiate(&mut store, module)?;
    let memory = instance
      .get_memory(&mut store, "memory")
      .context("missing Wasm plugin memory")?;
    Ok(WasmtimeInstance {
      instance,
      store,
      memory,
      id: Arc::new(()),
    })
  }

  fn function(&self, instance: &mut Self::Instance, name: &str) -> Result<Self::Function> {
    let function = instance
      .instance
      .get_func(&mut instance.store, name)
      .with_context(|| format!("missing Wasm function export: {name}"))?;
    let ty = function.ty(&instance.store);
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
    Ok((Arc::clone(&instance.id), function, result))
  }

  fn read_memory_buffer(
    &self,
    instance: &Self::Instance,
    offset: u32,
    buf: &mut [u8],
  ) -> Result<()> {
    Ok(
      instance
        .memory
        .read(&instance.store, offset as usize, buf)?,
    )
  }

  fn write_memory_buffer(
    &self,
    instance: &mut Self::Instance,
    offset: u32,
    bytes: &[u8],
  ) -> Result<()> {
    Ok(
      instance
        .memory
        .write(&mut instance.store, offset as usize, bytes)?,
    )
  }

  fn call_function(
    &self,
    instance: &mut Self::Instance,
    (id, function, result): &Self::Function,
    args: &[Value],
  ) -> Result<Option<Value>> {
    ensure!(
      Arc::ptr_eq(id, &instance.id),
      "Wasm function belongs to another instance"
    );
    let mut result = *result;
    let args = args
      .iter()
      .map(|arg| match *arg {
        Value::I32(value) => Val::I32(value as i32),
        Value::I64(value) => Val::I64(value as i64),
      })
      .collect::<Vec<_>>();
    function
      .call(&mut instance.store, &args, result.as_mut_slice())
      .inspect_err(|_| self.trapped.get_or_default().set(true))?;
    match result {
      None => Ok(None),
      Some(Val::I32(value)) => Ok(Some(Value::I32(value as u32))),
      Some(Val::I64(value)) => Ok(Some(Value::I64(value as u64))),
      Some(_) => bail!("unsupported Wasm ABI result"),
    }
  }
}
