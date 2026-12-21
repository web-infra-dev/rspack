// This crate introduces a smart pointer called BindingCell.
//
// When the "napi" feature is disabled, BindingCell uses the sys_binding module as a simple alias for Box.
//
// When the "napi" feature is enabled, BindingCell uses the napi_binding module.
// 1. BindingCell establishes a 1:1 relationship between a Rust instance and a JS Object.
// 2. BindingCell allocates its JS reflection heap (`Arc<Heap>`) lazily on first `reflector()`
//    or `downgrade()` call, and creates a JS Object only when converting a Rust instance to a JS object.
// 3. The JS Object holds a weak reference to the Rust instance. If the Rust instance is dropped,
//    any attempt to access the JS Object will throw an exception indicating that the Rust instance has been dropped.

#[cfg(feature = "napi")]
mod napi_binding {
  use std::{
    any::TypeId,
    fmt,
    hash::{Hash, Hasher},
    ops::{Deref, DerefMut},
    sync::{Arc, Weak},
  };

  use derive_more::Debug;
  use napi::{
    Env,
    bindgen_prelude::{Object, ToNapiValue},
  };
  use once_cell::sync::OnceCell;
  use rspack_cacheable::with::AsInnerConverter;
  use rspack_napi::{ThreadsafeOneShotRef, object_assign};
  use rspack_sources::BoxSource;
  use rustc_hash::FxHashMap;

  use crate::{
    AssetInfo, CodeGenerationResult, CodeGenerationResults, CompilationAssets, FreezeLock,
    SourceType, with_thread_local_allocator,
  };

  pub struct WeakBindingCell<T: ?Sized> {
    ptr: *mut T,
    heap: Weak<Heap>,
  }

  impl<T: ?Sized> WeakBindingCell<T> {
    pub fn upgrade(&self) -> Option<BindingCell<T>> {
      self.heap.upgrade().map(|heap| BindingCell {
        ptr: self.ptr,
        heap: OnceCell::with_value(heap),
      })
    }
  }

  #[derive(Default, Debug, Clone)]
  pub struct Reflector {
    heap: Weak<Heap>,
  }

  impl Reflector {
    pub fn set_jsobject(&self, env: &Env, object: Object) -> napi::Result<()> {
      let heap = self.heap.upgrade().ok_or_else(|| {
        napi::Error::new(
          napi::Status::GenericFailure,
          "Failed to upgrade weak reference to heap",
        )
      })?;

      heap.jsobject.get_or_try_init(|| match &heap.variant {
        HeapVariant::AssetInfo(_asset_info) => ThreadsafeOneShotRef::new(env.raw(), object),
        _ => unreachable!(),
      })?;
      Ok(())
    }
  }

  impl ToNapiValue for Reflector {
    unsafe fn to_napi_value(
      raw_env: napi::sys::napi_env,
      val: Self,
    ) -> napi::Result<napi::sys::napi_value> {
      with_thread_local_allocator(|allocator| {
        let heap = val.heap.upgrade().ok_or_else(|| {
          napi::Error::new(
            napi::Status::GenericFailure,
            "Failed to upgrade weak reference to heap",
          )
        })?;

        let raw_ref = heap.jsobject.get_or_try_init(|| match &heap.variant {
          HeapVariant::AssetInfo(asset_info) => {
            let binding_cell = BindingCell {
              ptr: asset_info.as_ref() as *const AssetInfo as *mut AssetInfo,
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_asset_info(raw_env, &binding_cell)?;
            let target = Object::from_raw(raw_env, napi_val);
            ThreadsafeOneShotRef::new(raw_env, target)
          }
          HeapVariant::CodeGenerationResult(code_generation_result) => {
            let binding_cell = BindingCell {
              ptr: code_generation_result.as_ref() as *const CodeGenerationResult
                as *mut CodeGenerationResult,
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_code_generation_result(raw_env, &binding_cell)?;
            let target = Object::from_raw(raw_env, napi_val);
            ThreadsafeOneShotRef::new(raw_env, target)
          }
          HeapVariant::Sources(sources) => {
            let binding_cell = BindingCell {
              ptr: sources.as_ref() as *const FxHashMap<SourceType, BoxSource>
                as *mut FxHashMap<SourceType, BoxSource>,
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_sources(raw_env, &binding_cell)?;
            let target = Object::from_raw(raw_env, napi_val);
            ThreadsafeOneShotRef::new(raw_env, target)
          }
          HeapVariant::CodeGenerationResults(code_generation_results) => {
            let binding_cell = BindingCell {
              ptr: code_generation_results.as_ref() as *const CodeGenerationResults
                as *mut CodeGenerationResults,
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_code_generation_results(raw_env, &binding_cell)?;
            let target = Object::from_raw(raw_env, napi_val);
            ThreadsafeOneShotRef::new(raw_env, target)
          }
          HeapVariant::Assets(assets) => {
            let binding_cell = BindingCell {
              ptr: std::ptr::from_ref(assets.as_ref()).cast_mut(),
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_assets(raw_env, &binding_cell)?;
            let target = Object::from_raw(raw_env, napi_val);
            ThreadsafeOneShotRef::new(raw_env, target)
          }
        })?;

        let result = unsafe { ToNapiValue::to_napi_value(raw_env, raw_ref)? };

        match &heap.variant {
          HeapVariant::AssetInfo(asset_info) => {
            let binding_cell = BindingCell {
              ptr: asset_info.as_ref() as *const AssetInfo as *mut AssetInfo,
              heap: OnceCell::with_value(heap.clone()),
            };
            let napi_val = allocator.allocate_asset_info(raw_env, &binding_cell)?;
            let new_object = Object::from_raw(raw_env, napi_val);
            let mut original_object = Object::from_raw(raw_env, result);
            object_assign(&mut original_object, &new_object)?;
            Ok(result)
          }
          _ => Ok(result),
        }
      })
    }
  }

  pub trait Reflectable {
    fn reflector(&self) -> Reflector;
  }

  // The reason HeapVariant does not use the generic type T is that for types requiring the implementation of the Reflectable trait,
  // the implementation of Reflectable needs to use the concrete type T, which prevents the trait from inheriting the Reflectable trait.
  #[derive(Debug)]
  #[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
  enum HeapVariant {
    AssetInfo(Box<AssetInfo>),
    CodeGenerationResults(Box<CodeGenerationResults>),
    CodeGenerationResult(Box<CodeGenerationResult>),
    Sources(Box<FxHashMap<SourceType, BoxSource>>),
    Assets(Box<FreezeLock<CompilationAssets>>),
  }

  #[derive(Debug)]
  #[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
  struct Heap {
    variant: HeapVariant,
    #[debug(skip)]
    jsobject: OnceCell<ThreadsafeOneShotRef>,
  }

  pub struct BindingCell<T: ?Sized> {
    // Always points to the stable heap-allocated `T`.
    // Owned by `self` until `heap` is lazily initialized, at which point `Arc<Heap>` takes ownership.
    ptr: *mut T,
    heap: OnceCell<Arc<Heap>>,
  }

  #[cfg(allocative)]
  impl<T: rspack_allocative::Visit + ?Sized> rspack_allocative::Allocative for BindingCell<T> {
    fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
      use rspack_allocative::Key;

      let mut visitor = visitor.enter_self_sized::<Self>();
      if self.heap.get().is_some() {
        visitor.visit_field(Key::new("heap"), &self.heap);
      } else {
        let mut ptr_visitor = visitor.enter_unique(Key::new("ptr"), std::mem::size_of::<*mut T>());
        self.as_ref().visit_memory(&mut ptr_visitor);
        ptr_visitor.exit();
      }
      visitor.exit();
    }
  }

  impl<T: ?Sized> BindingCell<T> {
    fn from_boxed(boxed: Box<T>) -> Self {
      Self {
        ptr: Box::into_raw(boxed),
        heap: OnceCell::new(),
      }
    }
  }

  impl<T: ?Sized + 'static> BindingCell<T> {
    fn heap(&self) -> &Arc<Heap> {
      self.heap.get_or_init(|| {
        let type_id = TypeId::of::<T>();

        macro_rules! init_variant {
          ($variant:path, $target:ty) => {
            if type_id == TypeId::of::<$target>() {
              let boxed = unsafe { Box::from_raw(self.ptr as *mut $target) };
              return Arc::new(Heap {
                variant: $variant(boxed),
                jsobject: OnceCell::default(),
              });
            }
          };
        }

        init_variant!(HeapVariant::AssetInfo, AssetInfo);
        init_variant!(HeapVariant::CodeGenerationResults, CodeGenerationResults);
        init_variant!(HeapVariant::CodeGenerationResult, CodeGenerationResult);
        init_variant!(HeapVariant::Sources, FxHashMap<SourceType, BoxSource>);
        init_variant!(HeapVariant::Assets, FreezeLock<CompilationAssets>);

        unreachable!()
      })
    }

    pub fn reflector(&self) -> Reflector {
      Reflector {
        heap: Arc::downgrade(self.heap()),
      }
    }

    pub fn downgrade(&self) -> WeakBindingCell<T> {
      WeakBindingCell {
        ptr: self.ptr,
        heap: Arc::downgrade(self.heap()),
      }
    }
  }

  impl<T: ?Sized + 'static> Reflectable for BindingCell<T> {
    fn reflector(&self) -> Reflector {
      BindingCell::reflector(self)
    }
  }

  impl<T: ?Sized> Drop for BindingCell<T> {
    fn drop(&mut self) {
      if self.heap.get_mut().is_none() {
        // SAFETY: `heap` was never initialized, so `self` still exclusively owns `self.ptr`.
        unsafe { drop(Box::from_raw(self.ptr)) };
      }
    }
  }

  unsafe impl<T: ?Sized + Send> Send for BindingCell<T> {}
  unsafe impl<T: ?Sized + Send + Sync> Sync for BindingCell<T> {}

  impl<T: ?Sized + fmt::Debug> fmt::Debug for BindingCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      self.as_ref().fmt(f)
    }
  }

  impl BindingCell<AssetInfo> {
    pub fn new(asset_info: AssetInfo) -> Self {
      Self::from_boxed(Box::new(asset_info))
    }
  }

  impl From<AssetInfo> for BindingCell<AssetInfo> {
    fn from(asset_info: AssetInfo) -> Self {
      Self::new(asset_info)
    }
  }

  impl BindingCell<CodeGenerationResults> {
    pub fn new(code_generation_results: CodeGenerationResults) -> Self {
      Self::from_boxed(Box::new(code_generation_results))
    }
  }

  impl From<CodeGenerationResults> for BindingCell<CodeGenerationResults> {
    fn from(code_generation_results: CodeGenerationResults) -> Self {
      Self::new(code_generation_results)
    }
  }

  impl BindingCell<CodeGenerationResult> {
    pub fn new(code_generation_result: CodeGenerationResult) -> Self {
      Self::from_boxed(Box::new(code_generation_result))
    }
  }

  impl From<CodeGenerationResult> for BindingCell<CodeGenerationResult> {
    fn from(code_generation_result: CodeGenerationResult) -> Self {
      Self::new(code_generation_result)
    }
  }

  impl BindingCell<FxHashMap<SourceType, BoxSource>> {
    pub fn new(sources: FxHashMap<SourceType, BoxSource>) -> Self {
      Self::from_boxed(Box::new(sources))
    }
  }

  impl From<FxHashMap<SourceType, BoxSource>> for BindingCell<FxHashMap<SourceType, BoxSource>> {
    fn from(sources: FxHashMap<SourceType, BoxSource>) -> Self {
      Self::new(sources)
    }
  }

  impl BindingCell<FreezeLock<CompilationAssets>> {
    pub fn new(assets: FreezeLock<CompilationAssets>) -> Self {
      Self::from_boxed(Box::new(assets))
    }
  }

  impl From<FreezeLock<CompilationAssets>> for BindingCell<FreezeLock<CompilationAssets>> {
    fn from(assets: FreezeLock<CompilationAssets>) -> Self {
      Self::new(assets)
    }
  }

  impl<T: ?Sized> AsRef<T> for BindingCell<T> {
    fn as_ref(&self) -> &T {
      unsafe { &*self.ptr }
    }
  }

  impl<T: ?Sized> AsMut<T> for BindingCell<T> {
    fn as_mut(&mut self) -> &mut T {
      unsafe { &mut *self.ptr }
    }
  }

  impl<T: ?Sized> Deref for BindingCell<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
      unsafe { &*self.ptr }
    }
  }

  impl<T: ?Sized> DerefMut for BindingCell<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
      unsafe { &mut *self.ptr }
    }
  }

  impl<T: Clone + Into<BindingCell<T>>> Clone for BindingCell<T> {
    fn clone(&self) -> Self {
      let val = self.as_ref().clone();
      val.into()
    }
  }

  impl<T: ?Sized + Hash> Hash for BindingCell<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
      self.as_ref().hash(state);
    }
  }

  impl<T: ?Sized + PartialEq> PartialEq for BindingCell<T> {
    fn eq(&self, other: &Self) -> bool {
      self.as_ref() == other.as_ref()
    }
  }

  impl<T: ?Sized + Eq> Eq for BindingCell<T> {}

  impl<T: Default + Into<BindingCell<T>>> Default for BindingCell<T> {
    fn default() -> Self {
      let value: T = Default::default();
      value.into()
    }
  }

  impl<T: Into<BindingCell<T>>> AsInnerConverter for BindingCell<T> {
    type Inner = T;

    fn to_inner(&self) -> &Self::Inner {
      self.as_ref()
    }

    fn from_inner(data: Self::Inner) -> Self {
      data.into()
    }
  }

  // Implement rkyv traits for BindingCell<T>

  impl<T: rkyv::ArchiveUnsized + ?Sized> rkyv::Archive for BindingCell<T> {
    type Archived = rkyv::boxed::ArchivedBox<T::Archived>;
    type Resolver = rkyv::boxed::BoxResolver;

    fn resolve(&self, resolver: Self::Resolver, out: rkyv::Place<Self::Archived>) {
      rkyv::boxed::ArchivedBox::resolve_from_ref(self.as_ref(), resolver, out);
    }
  }

  impl<T, S> rkyv::Serialize<S> for BindingCell<T>
  where
    T: rkyv::SerializeUnsized<S> + ?Sized,
    S: rkyv::rancor::Fallible + ?Sized,
  {
    fn serialize(&self, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
      rkyv::boxed::ArchivedBox::serialize_from_ref(self.as_ref(), serializer)
    }
  }

  impl<T, D> rkyv::Deserialize<BindingCell<T>, D> for rkyv::boxed::ArchivedBox<T::Archived>
  where
    T: rkyv::ArchiveUnsized + rkyv::traits::LayoutRaw + ?Sized + 'static,
    T::Archived: rkyv::DeserializeUnsized<T, D>,
    D: rkyv::rancor::Fallible + ?Sized,
    D::Error: rkyv::rancor::Source,
  {
    fn deserialize(&self, deserializer: &mut D) -> Result<BindingCell<T>, D::Error> {
      let boxed: Box<T> = self.deserialize(deserializer)?;
      Ok(BindingCell::from_boxed(boxed))
    }
  }
}

#[cfg(not(feature = "napi"))]
mod sys_binding {
  pub type BindingCell<T> = Box<T>;
}

#[cfg(feature = "napi")]
pub use napi_binding::*;
#[cfg(not(feature = "napi"))]
pub use sys_binding::*;
