use std::{fmt, ops::Deref, sync::OnceLock};

use parking_lot::{MappedRwLockReadGuard, RwLock, RwLockReadGuard};
use rspack_cacheable::{
  Error,
  rkyv::{Archive, Deserialize, Place, Serialize, boxed::ArchivedBox, rancor::Fallible},
};

/// Value with independent build and publication lifetimes.
///
/// Inspired by [rustc's `FreezeLock`], adapted for cacheable build assets.
///
/// Building owns a `Box<T>`; freezing moves it into `OnceLock<Box<T>>` so reads
/// after publication do not acquire the build lock. Restored cache values are
/// already frozen and cannot be made mutable again.
///
/// [rustc's `FreezeLock`]: https://github.com/rust-lang/rust/blob/main/compiler/rustc_data_structures/src/sync/freeze.rs
pub struct FreezeLock<T> {
  frozen: OnceLock<Box<T>>,
  building: RwLock<Option<Box<T>>>,
}

impl<T> FreezeLock<T> {
  pub fn new(value: T) -> Self {
    Self {
      frozen: OnceLock::new(),
      building: RwLock::new(Some(Box::new(value))),
    }
  }

  fn from_frozen(value: Box<T>) -> Self {
    Self {
      frozen: OnceLock::from(value),
      building: RwLock::new(None),
    }
  }

  pub fn read(&self) -> FreezeReadGuard<'_, T> {
    if let Some(value) = self.frozen.get() {
      return FreezeReadGuard(FreezeRead::Frozen(value));
    }
    let building = self.building.read();
    // Publication may have completed while we were waiting for the lock.
    if let Some(value) = self.frozen.get() {
      FreezeReadGuard(FreezeRead::Frozen(value))
    } else {
      FreezeReadGuard(FreezeRead::Building(RwLockReadGuard::map(
        building,
        |value| &**value.as_ref().expect("metadata must be initialized"),
      )))
    }
  }

  /// Exclusive access while constructing the containing module.
  pub fn get_mut(&mut self) -> &mut T {
    self
      .building
      .get_mut()
      .as_mut()
      .expect("metadata is already frozen")
  }

  /// Used only by field-specific APIs for metadata finalized after module build.
  pub(crate) fn update(&self, update: impl FnOnce(&mut T)) {
    let mut building = self.building.write();
    update(building.as_mut().expect("metadata is already frozen"));
  }

  pub fn freeze(&self) -> &T {
    if let Some(value) = self.frozen.get() {
      return value;
    }
    let mut building = self.building.write();
    self
      .frozen
      .get_or_init(|| building.take().expect("metadata must be initialized"))
  }
}

impl<T: Default> Default for FreezeLock<T> {
  fn default() -> Self {
    Self::new(T::default())
  }
}

impl<T> From<T> for FreezeLock<T> {
  fn from(value: T) -> Self {
    Self::new(value)
  }
}

impl<T: fmt::Debug> fmt::Debug for FreezeLock<T> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    self.read().fmt(f)
  }
}

pub struct FreezeReadGuard<'a, T: ?Sized>(FreezeRead<'a, T>);

enum FreezeRead<'a, T: ?Sized> {
  Building(MappedRwLockReadGuard<'a, T>),
  Frozen(&'a T),
}

impl<T: ?Sized> Deref for FreezeReadGuard<'_, T> {
  type Target = T;

  fn deref(&self) -> &Self::Target {
    match &self.0 {
      FreezeRead::Building(value) => value,
      FreezeRead::Frozen(value) => value,
    }
  }
}

impl<T: fmt::Debug + ?Sized> fmt::Debug for FreezeReadGuard<'_, T> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    self.deref().fmt(f)
  }
}

impl<T: Archive> Archive for FreezeLock<T> {
  type Archived = <Box<T> as Archive>::Archived;
  type Resolver = <Box<T> as Archive>::Resolver;

  fn resolve(&self, resolver: Self::Resolver, out: Place<Self::Archived>) {
    self
      .frozen
      .get()
      .expect("metadata must be frozen before caching")
      .resolve(resolver, out);
  }
}

impl<T: Archive, S> Serialize<S> for FreezeLock<T>
where
  Box<T>: Serialize<S>,
  S: Fallible<Error = Error> + ?Sized,
{
  fn serialize(&self, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
    self
      .frozen
      .get()
      .ok_or(Error::MessageError(
        "metadata must be frozen before caching",
      ))?
      .serialize(serializer)
  }
}

impl<T: Archive, D> Deserialize<FreezeLock<T>, D> for ArchivedBox<T::Archived>
where
  Self: Deserialize<Box<T>, D>,
  D: Fallible + ?Sized,
{
  fn deserialize(&self, deserializer: &mut D) -> Result<FreezeLock<T>, D::Error> {
    Ok(FreezeLock::from_frozen(
      <Self as Deserialize<Box<T>, D>>::deserialize(self, deserializer)?,
    ))
  }
}
