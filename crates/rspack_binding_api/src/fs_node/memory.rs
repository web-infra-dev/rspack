use std::{borrow::Cow, sync::Arc};

use napi::bindgen_prelude::{Buffer, BufferSlice, Either};
use rspack_core::{
  AssetWriter, OutputAsset,
  rspack_sources::{BoxSource, DevToolMapSource, RawBufferSource, SourceExt, source_content_eq},
};

use crate::compiler_scoped_tsfn::CompilerScopedTsFnHandle;

pub type WriteAssets = CompilerScopedTsFnHandle<Vec<JsMemoryAsset>, Option<Vec<bool>>>;

#[derive(Debug)]
pub struct MemoryAssetWriter(pub WriteAssets);

#[async_trait::async_trait]
impl AssetWriter for MemoryAssetWriter {
  async fn write_assets(
    &self,
    assets: Vec<OutputAsset>,
  ) -> rspack_error::Result<Option<Vec<bool>>> {
    self
      .0
      .call_with_sync(assets.into_iter().map(JsMemoryAsset::from).collect())
      .await
  }
}

#[napi(object, object_from_js = false)]
pub struct JsMemoryAsset {
  pub path: String,
  pub compare: bool,
  pub immutable: bool,
  pub file: JsMemoryFile,
}

impl From<OutputAsset> for JsMemoryAsset {
  fn from(asset: OutputAsset) -> Self {
    Self {
      path: asset.path.into_string(),
      compare: asset.compare,
      immutable: asset.immutable,
      file: JsMemoryFile {
        source: Some(asset.source),
      },
    }
  }
}

/// An inode owns its snapshot independently of the compilation and the compiler.
/// Only the JS thread accesses this wrapper. No Rust borrow survives a method call.
#[napi]
pub struct JsMemoryFile {
  source: Option<BoxSource>,
}

impl JsMemoryFile {
  fn source(&self) -> napi::Result<&BoxSource> {
    self
      .source
      .as_ref()
      .ok_or_else(|| napi::Error::from_reason("Memory file has been released"))
  }

  // Keep one representation per inode. Borrow contiguous sources directly,
  // and share a composite's first rendering across all readers.
  fn materialize(&mut self) -> napi::Result<()> {
    if let Cow::Owned(bytes) = self.source()?.buffer() {
      self.source = Some(RawBufferSource::from(bytes).boxed());
    }
    Ok(())
  }
}

#[napi]
impl JsMemoryFile {
  // A tiny JS wrapper can own a large graph. Drop it deterministically on
  // overwrite or a skipped write, without waiting for the next V8 collection.
  #[napi]
  pub fn release(&mut self) {
    self.source = None;
  }

  #[napi]
  pub fn size(&mut self) -> napi::Result<f64> {
    // Counting a lazy map would serialize it once to count and again to serve.
    if self.source()?.as_ref().as_any().is::<DevToolMapSource>() {
      self.materialize()?;
    }
    Ok(self.source()?.size() as f64)
  }

  #[napi]
  pub fn equals(&self, previous: &JsMemoryFile) -> napi::Result<bool> {
    let current = self.source()?;
    let previous = previous.source()?;
    Ok(Arc::ptr_eq(current, previous) || source_content_eq(current.as_ref(), previous.as_ref()))
  }

  #[napi]
  pub fn buffer(&mut self) -> napi::Result<Buffer> {
    self.materialize()?;
    Ok(self.source()?.buffer().into_owned().into())
  }

  #[napi]
  pub fn read(
    &mut self,
    mut target: BufferSlice<'_>,
    offset: u32,
    length: u32,
    position: f64,
  ) -> napi::Result<Either<u32, Buffer>> {
    let Some(target) = target.get_mut(offset as usize..) else {
      return Ok(Either::A(0));
    };
    self.materialize()?;
    let bytes = self.source()?.buffer();
    let remaining = bytes.get(position as usize..).unwrap_or_default();
    let count = remaining.len().min(target.len()).min(length as usize);
    // On WASI the incoming slice can be a copy in linear memory. Writing to
    // it will not update Node's stream pool. Return only the requested chunk.
    if cfg!(target_family = "wasm") {
      return Ok(Either::B(remaining[..count].to_vec().into()));
    }
    target[..count].copy_from_slice(&remaining[..count]);
    Ok(Either::A(count as u32))
  }
}
