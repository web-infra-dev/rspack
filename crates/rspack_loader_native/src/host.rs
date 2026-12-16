//! The dynamic library is trusted native code. Raw pointers are confined to this boundary.
use std::{
  ffi::c_void,
  io::{self, ErrorKind, Read, Write},
  ptr::NonNull,
  sync::Arc,
};

use libloading::Library;
use rspack_error::{Error, Label, Result, Severity, error};
use rspack_native_loader_sdk::{ABI_VERSION, Api, Bytes, Header, Host, Input, NO_SPAN};
use rspack_paths::{Utf8Path, Utf8PathBuf};

#[derive(Default)]
struct Call {
  output: Option<(Vec<u8>, Vec<u8>)>,
  diagnostics: Vec<Error>,
}

unsafe extern "C" fn output(call: *mut c_void, code: Bytes, map: Bytes) {
  let call = unsafe { &mut *call.cast::<Call>() };
  if call.output.is_some() {
    call
      .diagnostics
      .push(error!("Native loader returned output twice"));
    return;
  }
  call.output = Some(unsafe { (code.slice().to_vec(), map.slice().to_vec()) });
}

unsafe extern "C" fn diagnostic(
  call: *mut c_void,
  severity: u32,
  message: Bytes,
  start: usize,
  end: usize,
) {
  let call = unsafe { &mut *call.cast::<Call>() };
  let message = String::from_utf8_lossy(unsafe { message.slice() }).into_owned();
  let mut diagnostic = if severity == 0 {
    Error::warning(message)
  } else {
    Error::error(message)
  };
  if start != NO_SPAN && end >= start {
    diagnostic.labels = Some(vec![Label {
      name: None,
      offset: start,
      len: end - start,
    }]);
  }
  call.diagnostics.push(diagnostic);
}

static HOST: Host = Host {
  header: Header {
    version: ABI_VERSION,
    size: size_of::<Host>(),
  },
  output,
  diagnostic,
};

pub(super) struct Image {
  // Function pointers remain valid while this handle and every Instance retain the image.
  api: Api,
  _library: Library,
}

// Verify the complete cached image without allocating another library-sized buffer.
fn matches_snapshot(path: &Utf8Path, bytes: &[u8]) -> io::Result<bool> {
  let mut file = std::fs::File::open(path)?;
  if file.metadata()?.len() != bytes.len() as u64 {
    return Ok(false);
  }
  let mut buffer = [0u8; 16 * 1024];
  for expected in bytes.chunks(buffer.len()) {
    file.read_exact(&mut buffer[..expected.len()])?;
    if &buffer[..expected.len()] != expected {
      return Ok(false);
    }
  }
  Ok(file.read(&mut buffer[..1])? == 0)
}

fn snapshot(bytes: &[u8], fingerprint: &str) -> Result<Utf8PathBuf> {
  let cache_dir =
    dirs::cache_dir().ok_or_else(|| error!("Cannot locate user cache for native loader images"))?;
  let dir = Utf8PathBuf::from_path_buf(cache_dir)
    .map_err(|_| error!("Native loader cache path must be UTF-8"))?
    .join("rspack")
    .join("native-loaders-v1/images");
  std::fs::create_dir_all(&dir).map_err(Error::from_error)?;
  let path = dir
    .join(fingerprint)
    .with_extension(std::env::consts::DLL_EXTENSION);
  let exists = || match matches_snapshot(&path, bytes) {
    Ok(true) => Ok(true),
    Ok(false) => Err(error!(
      "Corrupt native loader image at {path}. Remove this file and retry."
    )),
    Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
    Err(error) => Err(Error::from_error(error)),
  };
  if exists()? {
    return Ok(path);
  }
  // Only first-time publication takes this cross-process lock. A crashed writer
  // releases it automatically and leaves at most one staging file to reclaim.
  let lock = std::fs::File::options()
    .create(true)
    .truncate(false)
    .read(true)
    .write(true)
    .open(dir.join("publish.lock"))
    .map_err(Error::from_error)?;
  lock.lock().map_err(Error::from_error)?;
  if !exists()? {
    let staging = dir.join("pending");
    match std::fs::remove_file(&staging) {
      Ok(()) => (),
      Err(error) if error.kind() == ErrorKind::NotFound => (),
      Err(error) => return Err(Error::from_error(error)),
    }
    let mut options = std::fs::File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&staging).map_err(Error::from_error)?;
    file.write_all(bytes).map_err(Error::from_error)?;
    drop(file);
    std::fs::rename(&staging, &path).map_err(Error::from_error)?;
  }
  Ok(path)
}

impl Image {
  pub(super) fn load(path: &Utf8Path, bytes: &[u8], fingerprint: &str) -> Result<Arc<Self>> {
    let image_path = snapshot(bytes, fingerprint)?;
    // SAFETY: native loaders are trusted code, with entry points specified in rspack_loader.h.
    let library = unsafe { Library::new(image_path.as_std_path()) }
      .map_err(|e| error!("Cannot load {}: {e}", path))?;
    let entry =
      unsafe { library.get::<unsafe extern "C" fn() -> *const Api>(b"rspack_loader_v1\0") }
        .map_err(|e| error!("{} does not export rspack_loader_v1: {e}", path))?;
    let ptr = unsafe { entry() };
    let header = unsafe { ptr.cast::<Header>().as_ref() }
      .ok_or_else(|| error!("Native loader returned a null ABI table"))?;
    if header.version != ABI_VERSION || header.size < size_of::<Api>() {
      return Err(error!(
        "Incompatible native loader ABI in {}: expected v{ABI_VERSION}, got v{} ({} bytes)",
        path, header.version, header.size
      ));
    }
    Ok(Arc::new(Self {
      api: unsafe { *ptr },
      _library: library,
    }))
  }
}

pub(super) struct Instance {
  image: Arc<Image>,
  state: NonNull<c_void>,
}
// ABI v1 requires init's state to support concurrent synchronous transforms.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Instance {
  pub(super) fn new(image: Arc<Image>, options: &str) -> Result<Self> {
    let mut call = Call::default();
    let state = unsafe {
      (image.api.init)(
        &HOST,
        Bytes::new(options.as_bytes()),
        (&raw mut call).cast(),
      )
    };
    let state = NonNull::new(state).ok_or_else(|| {
      call
        .diagnostics
        .pop()
        .unwrap_or_else(|| error!("Native loader initialization failed"))
    })?;
    Ok(Self { image, state })
  }

  pub(super) fn transform(
    &self,
    input: &Input,
    source: &str,
    mut emit: impl FnMut(Error),
  ) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut call = Call::default();
    let ok =
      unsafe { (self.image.api.transform)(self.state.as_ptr(), input, (&raw mut call).cast()) };
    let mut first_error = None;
    for mut diagnostic in call.diagnostics {
      if let Some(labels) = &diagnostic.labels {
        if labels
          .iter()
          .any(|label| source.get(label.offset..label.offset + label.len).is_none())
        {
          return Err(error!(
            "Native loader returned an invalid UTF-8 diagnostic range"
          ));
        }
        diagnostic.src = Some(source.into());
      }
      if diagnostic.severity == Severity::Error && first_error.is_none() {
        first_error = Some(diagnostic);
      } else {
        emit(diagnostic);
      }
    }
    if let Some(error) = first_error {
      return Err(error);
    }
    if !ok {
      return Err(error!("Native loader transform failed"));
    }
    call
      .output
      .ok_or_else(|| error!("Native loader transform did not return output"))
  }
}

impl Drop for Instance {
  fn drop(&mut self) {
    unsafe { (self.image.api.deinit)(self.state.as_ptr()) };
  }
}
