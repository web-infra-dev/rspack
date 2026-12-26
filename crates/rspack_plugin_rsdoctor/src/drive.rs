use rspack_hook::define_hook;
#[cfg(allocative)]
use rspack_util::rspack_allocative;

use crate::{
  RsdoctorAssetPatch, RsdoctorChunkGraph, RsdoctorModuleGraph, RsdoctorModuleIdsPatch,
  RsdoctorModuleSourcesPatch,
  optimization::{Timings, Trial},
};

define_hook!(RsdoctorPluginModuleGraph: SeriesBail(data: &mut RsdoctorModuleGraph) -> bool, intercept = true);
define_hook!(RsdoctorPluginChunkGraph: SeriesBail(data: &mut RsdoctorChunkGraph) -> bool, intercept = true);
define_hook!(RsdoctorPluginModuleIds: SeriesBail(data: &mut RsdoctorModuleIdsPatch) -> bool, intercept = true);
define_hook!(RsdoctorPluginModuleSources: SeriesBail(data: &mut RsdoctorModuleSourcesPatch) -> bool, intercept = true);
define_hook!(RsdoctorPluginAssets: SeriesBail(data: &mut RsdoctorAssetPatch) -> bool, intercept = true);

define_hook!(RsdoctorPluginOptimizationTrial: SeriesBail(compilation: &rspack_core::Compilation, timings: &Timings) -> Trial, intercept = true);

#[derive(Debug, Default)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct RsdoctorPluginHooks {
  #[cfg_attr(allocative, allocative(skip))]
  pub module_graph: RsdoctorPluginModuleGraphHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub chunk_graph: RsdoctorPluginChunkGraphHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub module_ids: RsdoctorPluginModuleIdsHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub module_sources: RsdoctorPluginModuleSourcesHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub assets: RsdoctorPluginAssetsHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub optimization_trial: RsdoctorPluginOptimizationTrialHook,
}
