use rspack_core::{
  ConditionalInitFragment, DefaultInteropInitFragment, ImportAttributes, InitFragment,
  InitFragmentExt, InitFragmentKey, InitFragmentStage, RuntimeCondition,
};

pub(crate) const RSTEST_ATTR_KEY: &str = "rstest";
pub(crate) const RSTEST_ATTR_IMPORT_ACTUAL: &str = "importActual";
pub(crate) const RSTEST_ATTR_IMPORT_MOCK: &str = "importMock";

pub(crate) fn rstest_import_attr(attributes: Option<&ImportAttributes>) -> Option<&str> {
  attributes.and_then(|attrs| attrs.get(RSTEST_ATTR_KEY))
}

pub(crate) fn is_import_actual_attr(attributes: Option<&ImportAttributes>) -> bool {
  rstest_import_attr(attributes) == Some(RSTEST_ATTR_IMPORT_ACTUAL)
}

pub(crate) fn is_import_mock_attr(attributes: Option<&ImportAttributes>) -> bool {
  rstest_import_attr(attributes) == Some(RSTEST_ATTR_IMPORT_MOCK)
}

pub(crate) fn make_rstest_import_attrs(value: &str) -> ImportAttributes {
  let mut attrs = ImportAttributes::default();
  attrs.insert(RSTEST_ATTR_KEY.to_string(), value.to_string());
  attrs
}

/// Clone an `InitFragmentKey::ESMImport` `ConditionalInitFragment` at a new
/// `StageESMImports` position, optionally transforming its content string.
#[allow(clippy::borrowed_box)] // `Clone` is implemented on `Box<dyn InitFragment>` via `clone_trait_object!`.
pub(crate) fn clone_esm_import_fragment_at(
  fragment: &Box<dyn InitFragment>,
  position: i32,
  transform_content: impl FnOnce(&str) -> String,
) -> Option<Box<dyn InitFragment>> {
  let key = fragment.key().clone();
  let InitFragmentKey::ESMImport(_) = &key else {
    return None;
  };
  let cloned: Box<dyn InitFragment> = fragment.clone();
  let conditional = cloned
    .into_any()
    .downcast::<ConditionalInitFragment>()
    .ok()?;
  Some(
    ConditionalInitFragment::new(
      transform_content(conditional.content()),
      InitFragmentStage::StageESMImports,
      position,
      key,
      None,
      RuntimeCondition::Boolean(true),
    )
    .boxed(),
  )
}

/// Clone an `InitFragmentKey::ESMDefaultInterop` `DefaultInteropInitFragment`
/// at a new `StageESMImports` position.
#[allow(clippy::borrowed_box)] // `Clone` is implemented on `Box<dyn InitFragment>` via `clone_trait_object!`.
pub(crate) fn clone_default_interop_fragment_at(
  fragment: &Box<dyn InitFragment>,
  position: i32,
) -> Option<Box<dyn InitFragment>> {
  let InitFragmentKey::ESMDefaultInterop(_) = fragment.key() else {
    return None;
  };
  let cloned: Box<dyn InitFragment> = fragment.clone();
  let default_interop = cloned
    .into_any()
    .downcast::<DefaultInteropInitFragment>()
    .ok()?;
  Some(
    DefaultInteropInitFragment::new(
      default_interop.import_var().to_string(),
      InitFragmentStage::StageESMImports,
      position,
      RuntimeCondition::Boolean(true),
    )
    .boxed(),
  )
}
