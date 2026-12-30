use wasi_common::WasiCtx;
use wasmtime::{Caller, Extern, Linker};
use wiggle::{GuestMemory, run_in_dummy_executor};

fn with_guest_memory<T: 'static, R>(
  mut caller: Caller<'_, T>,
  get_wasi: impl FnOnce(&mut T) -> &mut WasiCtx,
  call: impl FnOnce(&mut WasiCtx, &mut GuestMemory<'_>) -> anyhow::Result<R>,
) -> wasmtime::Result<R> {
  let result = match caller.get_export("memory") {
    Some(Extern::Memory(memory)) => {
      let (memory, data) = memory.data_and_store_mut(&mut caller);
      call(get_wasi(data), &mut GuestMemory::Unshared(memory))
    }
    Some(Extern::SharedMemory(memory)) => call(
      get_wasi(caller.data_mut()),
      &mut GuestMemory::Shared(memory.data()),
    ),
    _ => return Err(wasmtime::Error::msg("missing required memory export")),
  };
  result.map_err(wasmtime::Error::from_anyhow)
}

macro_rules! link_import {
  ($linker:ident, $get_wasi:ident, $namespace:literal, $name:literal, $host:path,
    ($($arg:ident: $ty:ty),*) -> $result:ty) => {
    $linker.func_wrap(
      $namespace,
      $name,
      move |caller: Caller<'_, T>, $($arg: $ty),*| -> wasmtime::Result<$result> {
        with_guest_memory(caller, $get_wasi, |ctx, memory| {
          // wasi-common's sync backend completes each host call on the current thread.
          run_in_dummy_executor($host(ctx, memory, $($arg),*))?
        })
      },
    )?;
  };
}

include!(concat!(env!("OUT_DIR"), "/wasi.rs"));
