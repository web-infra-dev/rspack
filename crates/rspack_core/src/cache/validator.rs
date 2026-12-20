use rspack_cacheable::cacheable;
use rspack_error::Result;
use rspack_paths::InternedPathSet;

use super::{
  file_cache_strategy::FileCacheHandle,
  snapshot::{Snapshot, SnapshotValidationResult},
};
use crate::Logger;

pub enum CacheValidatorResult {
  Valid,
  InvalidVersion,
  InvalidBuildDependencies,
  InvalidError,
}

#[cacheable]
#[derive(Debug)]
pub struct CacheValidator {
  rspack_pkg_version: String,
  cache_version: String,
  configured_build_dependencies: InternedPathSet,
  build_dependencies: InternedPathSet,
  build_dependencies_snapshot: Option<Snapshot>,
}

impl CacheValidator {
  pub fn new(
    rspack_pkg_version: String,
    cache_version: String,
    configured_build_dependencies: InternedPathSet,
  ) -> Self {
    Self {
      rspack_pkg_version,
      cache_version,
      configured_build_dependencies,
      build_dependencies: Default::default(),
      build_dependencies_snapshot: None,
    }
  }

  fn has_same_version(&self, other: &Self) -> bool {
    self.rspack_pkg_version == other.rspack_pkg_version && self.cache_version == other.cache_version
  }

  /// See webpack's persistent build snapshot validation:
  /// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/cache/PackFileCacheStrategy.js#L1345-L1429
  pub async fn validate(
    &mut self,
    data: Option<&[u8]>,
    handle: &FileCacheHandle,
  ) -> Result<CacheValidatorResult> {
    let Some(data) = data else {
      return Ok(CacheValidatorResult::InvalidError);
    };
    let validator = handle.codec().decode::<Self>(data)?;
    if !validator.has_same_version(self) {
      return Ok(CacheValidatorResult::InvalidVersion);
    }
    let Some(file_system_info) = handle.file_system_info() else {
      return Ok(CacheValidatorResult::Valid);
    };
    let Some(build_dependencies_snapshot) = &validator.build_dependencies_snapshot else {
      return Ok(CacheValidatorResult::InvalidError);
    };
    if validator.configured_build_dependencies != self.configured_build_dependencies {
      return Ok(CacheValidatorResult::InvalidBuildDependencies);
    }
    let logger = handle.logger();
    let start = logger.time("check build dependencies");
    let validation = file_system_info
      .check_snapshot_valid(build_dependencies_snapshot)
      .await;
    logger.time_end(start);
    let validation = validation?;
    Ok(match validation {
      SnapshotValidationResult::Valid => {
        *self = validator;
        CacheValidatorResult::Valid
      }
      SnapshotValidationResult::Invalid { .. } => CacheValidatorResult::InvalidBuildDependencies,
    })
  }

  /// See webpack's build dependency resolution and snapshot persistence:
  /// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/cache/PackFileCacheStrategy.js#L1510-L1625
  pub async fn update(
    &mut self,
    new_build_dependencies: Option<InternedPathSet>,
    handle: &FileCacheHandle,
  ) -> Result<Option<Vec<u8>>> {
    let Some(file_system_info) = handle.file_system_info() else {
      return handle.codec().encode(self).map(Some);
    };
    let Some(mut new_build_dependencies) = new_build_dependencies else {
      return Ok(None);
    };
    new_build_dependencies.retain(|path| !self.build_dependencies.contains(path));
    if new_build_dependencies.is_empty() && self.build_dependencies_snapshot.is_some() {
      return Ok(None);
    }

    let logger = handle.logger();
    logger.debug(format!(
      "Capturing build dependencies... ({} dependencies)",
      new_build_dependencies.len()
    ));
    let start = logger.time("resolve build dependencies");
    let resolved = file_system_info
      .resolve_build_dependencies(new_build_dependencies.iter().cloned())
      .await;
    logger.time_end(start);

    let start = logger.time("snapshot build dependencies");
    let snapshot = file_system_info
      .create_snapshot(
        None,
        &resolved.files,
        &resolved.contexts,
        &resolved.missing,
        file_system_info.build_dependencies_strategy(),
      )
      .await;
    logger.time_end(start);
    let snapshot = snapshot?;
    self.build_dependencies_snapshot = Some(
      if let Some(current) = self.build_dependencies_snapshot.take() {
        file_system_info.merge_snapshots(current, snapshot)
      } else {
        snapshot
      },
    );
    self.build_dependencies.extend(new_build_dependencies);
    handle.codec().encode(self).map(Some)
  }
}
