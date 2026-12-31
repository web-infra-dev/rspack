use rspack_util::{fx_hash::FxDashMap, source_map::SourceMapKind};

use crate::{
  CompilationHooks, CompilerHooks, CompilerOptions, ConcatenatedModuleHooks,
  ContextModuleFactoryHooks, GeneratorOptions, ModuleType, NormalModuleFactoryHooks,
  NormalModuleHooks, ParserAndGenerator, ParserOptions,
};

pub type BoxedParserAndGenerator = Box<dyn ParserAndGenerator>;
pub type BoxedParserAndGeneratorBuilder = Box<
  dyn 'static
    + Send
    + Sync
    + Fn(Option<&ParserOptions>, Option<&GeneratorOptions>) -> BoxedParserAndGenerator,
>;

#[non_exhaustive]
pub struct ApplyContext<'c> {
  pub(crate) module_source_map_kind: SourceMapKind,
  pub(crate) registered_parser_and_generator_builder:
    &'c mut FxDashMap<ModuleType, BoxedParserAndGeneratorBuilder>,
  pub compiler_hooks: &'c mut CompilerHooks,
  pub compilation_hooks: &'c mut CompilationHooks,
  pub normal_module_factory_hooks: &'c mut NormalModuleFactoryHooks,
  pub context_module_factory_hooks: &'c mut ContextModuleFactoryHooks,
  pub normal_module_hooks: &'c mut NormalModuleHooks,
  pub concatenated_module_hooks: &'c mut ConcatenatedModuleHooks,

  pub compiler_options: &'c CompilerOptions,
}

impl ApplyContext<'_> {
  /// Module and runtime hooks assign this value in plugin registration order.
  pub fn merge_module_source_map_kind(&mut self, kind: SourceMapKind) -> SourceMapKind {
    self.module_source_map_kind = self.module_source_map_kind.merge(kind);
    self.module_source_map_kind
  }

  pub fn register_parser_and_generator_builder(
    &mut self,
    module_type: ModuleType,
    parser_and_generator_builder: BoxedParserAndGeneratorBuilder,
  ) {
    self.normal_module_factory_hooks.has_custom_parser_builder = true;
    self.register_reusable_parser_and_generator_builder(module_type, parser_and_generator_builder);
  }

  /// Opt in only if skipping the builder for repeated imports has no observable effects.
  pub fn register_reusable_parser_and_generator_builder(
    &mut self,
    module_type: ModuleType,
    parser_and_generator_builder: BoxedParserAndGeneratorBuilder,
  ) {
    self
      .registered_parser_and_generator_builder
      .insert(module_type, parser_and_generator_builder);
  }
}
