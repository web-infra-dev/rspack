use real_tracing::{
  Event as TracingEvent, Id as TracingId, Subscriber as TracingSubscriber, field::Visit,
  span::Attributes,
};
use tracing_subscriber::{Layer, layer::Context, registry::LookupSpan};

use crate::{Metadata, Span, SpanId, subscriber};

/// A `tracing_subscriber` layer that forwards events and spans emitted by
/// external crates into Rspack's lightweight subscriber interface.
pub(crate) struct BridgeLayer;

fn span_id<S>(ctx: &Context<'_, S>, id: &TracingId) -> Option<SpanId>
where
  S: TracingSubscriber + for<'a> LookupSpan<'a>,
{
  ctx
    .span(id)
    .and_then(|span| span.extensions().get::<Span>().and_then(Span::id))
}

fn span_parts<S>(ctx: &Context<'_, S>, id: &TracingId) -> Option<(SpanId, Metadata<'static>)>
where
  S: TracingSubscriber + for<'a> LookupSpan<'a>,
{
  let span = ctx.span(id)?;
  let extensions = span.extensions();
  let span = extensions.get::<Span>()?;
  Some((span.id()?, span.metadata()?))
}

impl<S> Layer<S> for BridgeLayer
where
  S: TracingSubscriber + for<'a> LookupSpan<'a>,
{
  fn register_callsite(
    &self,
    _metadata: &'static real_tracing::Metadata<'static>,
  ) -> real_tracing::subscriber::Interest {
    real_tracing::subscriber::Interest::sometimes()
  }

  fn enabled(&self, metadata: &real_tracing::Metadata<'_>, _ctx: Context<'_, S>) -> bool {
    let level = *metadata.level();
    subscriber::active(level) && subscriber::filter_enabled(level, metadata.target())
  }

  fn max_level_hint(&self) -> Option<real_tracing::level_filters::LevelFilter> {
    Some(subscriber::max_level_hint())
  }

  fn on_event(&self, event: &TracingEvent<'_>, ctx: Context<'_, S>) {
    let metadata = event.metadata();
    let parent = ctx.current_span().id().and_then(|id| span_id(&ctx, id));
    let mut fields = |visitor: &mut dyn Visit| event.record(visitor);
    subscriber::dispatch_event(
      metadata.name(),
      metadata.target(),
      *metadata.level(),
      metadata.file().unwrap_or(""),
      metadata.line().unwrap_or(0),
      &mut fields,
      parent,
    );
  }

  fn on_new_span(&self, attrs: &Attributes<'_>, id: &TracingId, ctx: Context<'_, S>) {
    let metadata = attrs.metadata();
    let parent = if attrs.is_root() {
      None
    } else if attrs.is_contextual() {
      ctx.current_span().id().and_then(|id| span_id(&ctx, id))
    } else {
      attrs.parent().and_then(|id| span_id(&ctx, id))
    };
    let mut fields = |visitor: &mut dyn Visit| attrs.record(visitor);
    let span = subscriber::new_span(
      metadata.name(),
      metadata.target(),
      *metadata.level(),
      metadata.file().unwrap_or(""),
      metadata.line().unwrap_or(0),
      &mut fields,
      parent,
    );
    if span.id().is_some()
      && let Some(span_ref) = ctx.span(id)
    {
      span_ref.extensions_mut().insert(span);
    }
  }

  fn on_enter(&self, id: &TracingId, ctx: Context<'_, S>) {
    if let Some((span_id, metadata)) = span_parts(&ctx, id) {
      crate::span::enter_external(span_id, metadata);
    }
  }

  fn on_exit(&self, id: &TracingId, ctx: Context<'_, S>) {
    if let Some(id) = span_id(&ctx, id) {
      crate::span::exit_external(id);
    }
  }

  fn on_close(&self, id: TracingId, ctx: Context<'_, S>) {
    if let Some(span) = ctx.span(&id) {
      drop(span.extensions_mut().remove::<Span>());
    }
  }
}
