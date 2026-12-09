//! SDK for trusted, synchronous Rspack native loaders.
use std::{
  ffi::c_void,
  ops::Range,
  panic::{AssertUnwindSafe, catch_unwind},
};

pub const ABI_VERSION: u32 = 1;
pub const NO_SPAN: usize = usize::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
  pub ptr: *const u8,
  pub len: usize,
}
impl Bytes {
  pub fn new(bytes: &[u8]) -> Self {
    Self {
      ptr: bytes.as_ptr(),
      len: bytes.len(),
    }
  }

  /// # Safety
  /// The caller owns a readable buffer for the entire returned borrow.
  pub unsafe fn slice<'a>(self) -> &'a [u8] {
    if self.len == 0 {
      &[]
    } else {
      unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
  }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Header {
  pub version: u32,
  pub size: usize,
}

#[repr(C)]
pub struct Host {
  pub header: Header,
  pub output: unsafe extern "C" fn(*mut c_void, Bytes, Bytes),
  pub diagnostic: unsafe extern "C" fn(*mut c_void, u32, Bytes, usize, usize),
}

#[repr(C)]
pub struct Input {
  pub filename: Bytes,
  pub source: Bytes,
  pub mode: u32,
  pub source_map: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
  pub header: Header,
  pub init: unsafe extern "C" fn(*const Host, Bytes, *mut c_void) -> *mut c_void,
  pub transform: unsafe extern "C" fn(*const c_void, *const Input, *mut c_void) -> bool,
  pub deinit: unsafe extern "C" fn(*mut c_void),
}

pub struct Diagnostic {
  pub message: String,
  pub span: Option<Range<usize>>,
}
impl From<String> for Diagnostic {
  fn from(message: String) -> Self {
    Self {
      message,
      span: None,
    }
  }
}

pub struct Transform<'a> {
  pub filename: &'a str,
  pub source: &'a str,
  /// 0 = none, 1 = development, 2 = production.
  pub mode: u32,
  /// 0 = disabled, 1 = line mappings, 2 = column mappings.
  pub source_map: u32,
  host: &'a Host,
  call: *mut c_void,
}
impl Transform<'_> {
  pub fn is_development(&self) -> bool {
    self.mode == 1
  }
  pub fn warn(&self, warning: Diagnostic) {
    report(self.host, self.call, 0, warning);
  }
}
pub struct Output {
  pub code: String,
  pub map: Option<String>,
}

pub trait Loader: Send + Sync + Sized + 'static {
  fn new(options: &[u8]) -> Result<Self, Diagnostic>;
  fn transform(&self, input: Transform<'_>) -> Result<Output, Diagnostic>;
}

struct Instance<T> {
  host: &'static Host,
  loader: T,
}

fn report(host: &Host, call: *mut c_void, severity: u32, error: Diagnostic) {
  let (start, end) = error.span.map_or((NO_SPAN, NO_SPAN), |r| (r.start, r.end));
  unsafe {
    (host.diagnostic)(
      call,
      severity,
      Bytes::new(error.message.as_bytes()),
      start,
      end,
    )
  };
}

impl Api {
  pub const fn for_loader<T: Loader>() -> Self {
    Self {
      header: Header {
        version: ABI_VERSION,
        size: size_of::<Self>(),
      },
      init: init::<T>,
      transform: transform::<T>,
      deinit: deinit::<T>,
    }
  }
}

unsafe extern "C" fn init<T: Loader>(
  host: *const Host,
  options: Bytes,
  call: *mut c_void,
) -> *mut c_void {
  let header = unsafe { &*host.cast::<Header>() };
  if header.version != ABI_VERSION || header.size < size_of::<Host>() {
    return std::ptr::null_mut();
  }
  let host = unsafe { &*host };
  match guarded(|| T::new(unsafe { options.slice() })) {
    Ok(loader) => Box::into_raw(Box::new(Instance { host, loader })).cast(),
    Err(error) => {
      report(host, call, 1, error);
      std::ptr::null_mut()
    }
  }
}

unsafe extern "C" fn transform<T: Loader>(
  state: *const c_void,
  input: *const Input,
  call: *mut c_void,
) -> bool {
  let instance = unsafe { &*state.cast::<Instance<T>>() };
  let input = unsafe { &*input };
  let result = guarded(|| {
    let text = |bytes: Bytes| {
      std::str::from_utf8(unsafe { bytes.slice() }).map_err(|e| Diagnostic::from(e.to_string()))
    };
    instance.loader.transform(Transform {
      filename: text(input.filename)?,
      source: text(input.source)?,
      mode: input.mode,
      source_map: input.source_map,
      host: instance.host,
      call,
    })
  });
  match result {
    Ok(output) => {
      unsafe {
        (instance.host.output)(
          call,
          Bytes::new(output.code.as_bytes()),
          Bytes::new(output.map.as_deref().unwrap_or("").as_bytes()),
        )
      };
      true
    }
    Err(error) => {
      report(instance.host, call, 1, error);
      false
    }
  }
}

fn guarded<T>(call: impl FnOnce() -> Result<T, Diagnostic>) -> Result<T, Diagnostic> {
  catch_unwind(AssertUnwindSafe(call))
    .unwrap_or_else(|_| Err("native loader panicked".to_string().into()))
}

unsafe extern "C" fn deinit<T>(state: *mut c_void) {
  let _ = catch_unwind(AssertUnwindSafe(|| {
    drop(unsafe { Box::from_raw(state.cast::<Instance<T>>()) })
  }));
}

#[macro_export]
macro_rules! register_loader {
  ($loader:ty) => {
    #[unsafe(no_mangle)]
    pub extern "C" fn rspack_loader_v1() -> *const $crate::Api {
      static API: $crate::Api = $crate::Api::for_loader::<$loader>();
      &API
    }
  };
}
