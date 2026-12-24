use real_tracing::field::Visit;

use crate::{Fields, Metadata};

/// An event dispatched to the active [`Subscriber`](crate::Subscriber).
pub struct Event<'m, 'f> {
  metadata: &'m Metadata<'static>,
  fields: &'f mut Fields<'f>,
}

impl<'m, 'f> Event<'m, 'f> {
  pub(crate) fn new(metadata: &'m Metadata<'static>, fields: &'f mut Fields<'f>) -> Self {
    Self { metadata, fields }
  }

  pub fn metadata(&self) -> &'m Metadata<'static> {
    self.metadata
  }

  pub fn record(&mut self, visitor: &mut dyn Visit) {
    (self.fields)(visitor);
  }
}
