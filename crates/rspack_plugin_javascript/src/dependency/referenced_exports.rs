use itertools::Either;
use rspack_core::{ReferencedExport, ReferencedExportFlags, is_exports_object_referenced};

use crate::Atom;

/// A single empty path references the entire namespace. An empty list
/// references no exports.
pub(crate) enum ReferencedExports<Path = Option<Atom>> {
  Single(Path, ReferencedExportFlags),
  List(Vec<ReferencedExport>),
}

/// Borrow the resolved import path until we know whether the merge needs to
/// retain it. Stored tasks only keep empty and one-name paths inline.
pub(crate) type DependencyReferencedExports<'a> = ReferencedExports<&'a [Atom]>;

impl<Path> ReferencedExports<Path> {
  #[inline]
  pub fn is_empty(&self) -> bool {
    matches!(self, Self::List(items) if items.is_empty())
  }
}

impl DependencyReferencedExports<'_> {
  #[inline]
  pub fn into_owned(self) -> ReferencedExports {
    match self {
      Self::Single(path, flags) if path.len() <= 1 => {
        ReferencedExports::Single(path.first().cloned(), flags)
      }
      _ => ReferencedExports::List(self.into_vec()),
    }
  }

  #[inline]
  pub fn into_vec(self) -> Vec<ReferencedExport> {
    match self {
      Self::Single(path, flags) => vec![ReferencedExport {
        name: path.into(),
        flags,
      }],
      Self::List(items) => items,
    }
  }

  #[inline]
  pub fn is_exports_object(&self) -> bool {
    match self {
      Self::Single(path, _) => path.is_empty(),
      Self::List(items) => is_exports_object_referenced(items),
    }
  }

  #[inline]
  pub fn single(&self) -> Option<(&[Atom], ReferencedExportFlags)> {
    match self {
      Self::Single(path, flags) => Some((path, *flags)),
      Self::List(items) => match items.as_slice() {
        [item] => Some((&item.name, item.flags)),
        _ => None,
      },
    }
  }
}

impl ReferencedExports {
  #[inline]
  pub fn single_mut(&mut self) -> Option<(&[Atom], &mut ReferencedExportFlags)> {
    match self {
      Self::Single(name, flags) => Some((name.as_slice(), flags)),
      Self::List(items) => match items.as_mut_slice() {
        [item] => Some((&item.name, &mut item.flags)),
        _ => None,
      },
    }
  }

  #[inline]
  fn expand(name: Option<Atom>, flags: ReferencedExportFlags) -> ReferencedExport {
    let mut export = name.map_or_default(ReferencedExport::from);
    export.flags = flags;
    export
  }
}

impl IntoIterator for ReferencedExports {
  type Item = ReferencedExport;
  type IntoIter = Either<std::iter::Once<Self::Item>, std::vec::IntoIter<Self::Item>>;

  #[inline]
  fn into_iter(self) -> Self::IntoIter {
    match self {
      Self::Single(name, flags) => Either::Left(std::iter::once(Self::expand(name, flags))),
      Self::List(items) => Either::Right(items.into_iter()),
    }
  }
}
