use std::borrow::Cow;

use either::Either;
use rspack_intern::Atom;
use smallvec::smallvec;

use super::{ExportInfoData, ExportProvided, ExportsInfoData, UsageState, UsedName, UsedNameItem};
use crate::{
  ExportsInfoArtifact, InlinedUsedName, ProvidedExports, RuntimeSpec, UsageKey, UsedExports,
};

impl ExportsInfoData {
  pub fn get_read_only_export_info(&self, name: &Atom) -> &ExportInfoData {
    self
      .named_exports(name)
      .unwrap_or_else(|| self.other_exports_info())
  }

  pub fn get_read_only_export_info_recursive<'a>(
    &'a self,
    exports_info_artifact: &'a ExportsInfoArtifact,
    names: &[Atom],
  ) -> Option<&'a ExportInfoData> {
    let (first, suffix) = match names {
      [] => return None,
      [name] => return Some(self.get_read_only_export_info(name)),
      [first, suffix @ ..] => (first, suffix),
    };
    let export_info = self.get_read_only_export_info(first);
    let names = export_info.strip_self_default(suffix);
    if names.is_empty() {
      return Some(export_info);
    }

    export_info.exports_info().and_then(|nested_exports_info| {
      nested_exports_info
        .as_data(exports_info_artifact)
        .get_read_only_export_info_recursive(exports_info_artifact, names)
    })
  }

  pub fn get_nested_exports_info<'a>(
    &'a self,
    exports_info_artifact: &'a ExportsInfoArtifact,
    name: Option<&[Atom]>,
  ) -> Option<&'a ExportsInfoData> {
    if let Some(name) = name
      && !name.is_empty()
    {
      let info = self.get_read_only_export_info(&name[0]);
      if let Some(nested_exports_info) = info.exports_info() {
        return nested_exports_info
          .as_data(exports_info_artifact)
          .get_nested_exports_info(
            exports_info_artifact,
            Some(info.strip_self_default(&name[1..])),
          );
      }

      return None;
    }

    Some(self)
  }

  pub fn get_relevant_exports<'a>(
    &'a self,
    runtime: Option<&'a RuntimeSpec>,
  ) -> impl Iterator<Item = &'a ExportInfoData> {
    self
      .exports()
      .values()
      .chain(std::iter::once(self.other_exports_info()))
      .filter(move |info| {
        info.is_used(runtime) && !matches!(info.provided(), Some(ExportProvided::NotProvided))
      })
  }

  pub fn get_used_exports(&self, runtime: Option<&RuntimeSpec>) -> UsedExports {
    match self.other_exports_info().get_used(runtime) {
      UsageState::NoInfo => return UsedExports::Unknown,
      UsageState::Unknown | UsageState::OnlyPropertiesUsed | UsageState::Used => {
        return UsedExports::UsedNamespace(true);
      }
      _ => (),
    }

    let mut res = vec![];
    for export_info in self.exports().values() {
      let used = export_info.get_used(runtime);
      match used {
        UsageState::NoInfo => return UsedExports::Unknown,
        UsageState::Unknown => return UsedExports::UsedNamespace(true),
        UsageState::OnlyPropertiesUsed | UsageState::Used => {
          if let Some(name) = export_info.name().cloned() {
            res.push(name);
          }
        }
        _ => (),
      }
    }

    if res.is_empty() {
      let used = self.side_effects_only_info().get_used(runtime);
      match used {
        UsageState::NoInfo => return UsedExports::Unknown,
        UsageState::Unused => return UsedExports::UsedNamespace(false),
        _ => (),
      }
    }

    UsedExports::UsedNames(res)
  }

  pub fn get_provided_exports(&self) -> ProvidedExports {
    match self.other_exports_info().provided() {
      Some(ExportProvided::Unknown | ExportProvided::Provided) => {
        return ProvidedExports::ProvidedAll;
      }
      None => {
        return ProvidedExports::Unknown;
      }
      _ => {}
    }

    let mut ret = vec![];
    for export_info in self.exports().values() {
      match export_info.provided() {
        Some(ExportProvided::Provided | ExportProvided::Unknown) | None => {
          ret.push(export_info.name().cloned().unwrap_or_else(|| "".into()));
        }
        _ => {}
      }
    }
    ProvidedExports::ProvidedNames(ret)
  }

  pub fn get_export_info_without_mut_module_graph(&self, name: &Atom) -> Cow<'_, ExportInfoData> {
    if let Some(export_info) = self.named_exports(name) {
      return Cow::Borrowed(export_info);
    }

    Cow::Owned(ExportInfoData::new(
      self.id(),
      Some(name.clone()),
      Some(self.other_exports_info()),
    ))
  }

  pub fn is_module_used(&self, runtime: Option<&RuntimeSpec>) -> bool {
    if self.is_used(runtime) {
      return true;
    }

    !matches!(
      self.side_effects_only_info().get_used(runtime),
      UsageState::Unused
    )
  }

  pub fn is_used(&self, runtime: Option<&RuntimeSpec>) -> bool {
    if self.other_exports_info().is_used(runtime) {
      return true;
    }

    self
      .exports()
      .values_unordered()
      .any(|export_info| export_info.is_used(runtime))
  }

  pub fn is_export_provided(
    &self,
    exports_info_artifact: &ExportsInfoArtifact,
    names: &[Atom],
  ) -> Option<ExportProvided> {
    let name = names.first()?;
    let info_data = self.get_read_only_export_info(name);
    if let Some(nested_exports_info) = info_data.exports_info()
      && names.len() > 1
    {
      let names = info_data.strip_self_default(&names[1..]);
      if names.is_empty() {
        return info_data.provided();
      }
      return nested_exports_info
        .as_data(exports_info_artifact)
        .is_export_provided(exports_info_artifact, names);
    }

    let provided = info_data.provided()?;
    match provided {
      ExportProvided::Provided => {
        if names.len() == 1 {
          Some(ExportProvided::Provided)
        } else {
          None
        }
      }
      _ => Some(provided),
    }
  }

  pub fn get_used(
    &self,
    exports_info_artifact: &ExportsInfoArtifact,
    names: &[Atom],
    runtime: Option<&RuntimeSpec>,
  ) -> UsageState {
    if names.len() == 1 {
      return self.get_read_only_export_info(&names[0]).get_used(runtime);
    }
    if names.is_empty() {
      return self.other_exports_info().get_used(runtime);
    }

    let info_data = self.get_read_only_export_info(&names[0]);
    if let Some(nested_exports_info) = info_data.exports_info()
      && names.len() > 1
    {
      let names = info_data.strip_self_default(&names[1..]);
      if names.is_empty() {
        return info_data.get_used(runtime);
      }
      return nested_exports_info.as_data(exports_info_artifact).get_used(
        exports_info_artifact,
        names,
        runtime,
      );
    }

    info_data.get_used(runtime)
  }

  pub fn get_usage_key(&self, runtime: Option<&RuntimeSpec>) -> UsageKey {
    let mut key = UsageKey(Vec::with_capacity(self.exports().len() + 2));

    key.add(Either::Right(self.other_exports_info().get_used(runtime)));
    key.add(Either::Right(
      self.side_effects_only_info().get_used(runtime),
    ));

    for export_info in self.exports().values() {
      key.add(Either::Right(export_info.get_used(runtime)));
    }

    key
  }

  /// Resolve only inlined values for dependency hashing.
  #[inline]
  pub fn get_inlined_used_name(
    &self,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    names: &[Atom],
  ) -> Option<InlinedUsedName> {
    let (first, suffix) = names.split_first()?;
    let root = self.get_read_only_export_info(first);
    // Only nested exports can introduce an inline value below a non-inlined root.
    if !matches!(root.used_name(), Some(UsedNameItem::Inlined(_)))
      && (suffix.is_empty() || root.exports_info().is_none())
    {
      return None;
    }
    match root.get_used_name_for_path(exports_info_artifact, runtime, first, suffix)? {
      UsedName::Inlined(inlined) => Some(inlined),
      UsedName::Normal(_) => None,
    }
  }

  /// `Option<UsedName>` correspond to webpack `string | string[] | false`
  #[inline]
  pub fn get_used_name(
    &self,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    names: &[Atom],
  ) -> Option<UsedName> {
    let Some((name, suffix)) = names.split_first() else {
      return self.is_used(runtime).then(|| UsedName::Normal(smallvec![]));
    };

    self.get_read_only_export_info(name).get_used_name_for_path(
      exports_info_artifact,
      runtime,
      name,
      suffix,
    )
  }
}

impl ExportInfoData {
  /// Resolve a path starting at this export. The name is the fallback for unnamed exports.
  pub fn get_used_name_for_path(
    &self,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    name: &Atom,
    suffix: &[Atom],
  ) -> Option<UsedName> {
    let first = self.get_used_name(Some(name), runtime)?;
    let mut arr = match first {
      UsedNameItem::Str(first) => UsedName::Normal(smallvec![first]),
      UsedNameItem::Inlined(inlined) => UsedName::Inlined(InlinedUsedName::new(inlined)),
    };
    if suffix.is_empty() {
      return Some(arr);
    }

    if let Some(nested_exports_info) = self.exports_info()
      && self.get_used(runtime) == UsageState::OnlyPropertiesUsed
    {
      let nested_names = self.strip_self_default(suffix);
      if nested_names.len() < suffix.len() {
        arr.append([suffix[0].clone()]);
      }
      if nested_names.is_empty() {
        return Some(arr);
      }
      let nested = nested_exports_info
        .as_data(exports_info_artifact)
        .get_used_name(exports_info_artifact, runtime, nested_names)?;
      let nested = match nested {
        UsedName::Inlined(_) => return Some(nested),
        UsedName::Normal(names) => names,
      };
      arr.append(nested);
      return Some(arr);
    }

    arr.append(suffix.iter().cloned());
    Some(arr)
  }
}
