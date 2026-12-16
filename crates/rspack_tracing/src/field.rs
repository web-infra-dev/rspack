pub use real_tracing::field::{debug, display};
use real_tracing::{
  Level,
  callsite::{Callsite, Identifier},
  field::{FieldSet, Value, Visit},
  metadata::{Kind, Metadata},
  subscriber::Interest,
};

/// A callback that records structured fields into a visitor.
pub type Fields<'a> = dyn FnMut(&mut dyn Visit) + 'a;

/// A synthetic callsite with no fields, used where a [`FieldSet`] or
/// [`Metadata`] is required but Rspack does not create a static callsite.
struct EmptyCallsite;

impl Callsite for EmptyCallsite {
  fn set_interest(&self, _interest: Interest) {}

  fn metadata(&self) -> &Metadata<'_> {
    &EMPTY_METADATA
  }
}

static EMPTY_CALLSITE: EmptyCallsite = EmptyCallsite;
pub(crate) const EMPTY_ID: Identifier = Identifier(&EMPTY_CALLSITE);
pub(crate) const EMPTY_FIELDS: FieldSet = FieldSet::new(&[], EMPTY_ID);
static EMPTY_METADATA: Metadata<'static> = Metadata::new(
  "",
  "",
  Level::TRACE,
  None,
  None,
  None,
  EMPTY_FIELDS,
  Kind::EVENT,
);

/// A set of field names and values produced by the tracing macros.
#[derive(Clone, Copy)]
pub struct StaticFields<'a> {
  names: &'static [&'static str],
  values: &'a [&'a dyn Value],
}

impl<'a> StaticFields<'a> {
  pub const fn new(names: &'static [&'static str], values: &'a [&'a dyn Value]) -> Self {
    Self { names, values }
  }

  pub fn record(&self, visitor: &mut dyn Visit) {
    let fields = FieldSet::new(self.names, EMPTY_ID);
    for (name, value) in self.names.iter().zip(self.values) {
      if let Some(field) = fields.field(*name) {
        value.record(&field, visitor);
      }
    }
  }
}
