use std::{
  collections::BTreeSet,
  sync::{Arc, Mutex, MutexGuard},
};

use rspack_cacheable::cacheable;
use rspack_error::Result;
use rspack_paths::{InternedPathSet, RootTable, RootedPathSet};

use super::snapshot::{FileSystemInfo, Snapshot};
use crate::{
  InfrastructureLogger, Logger, cache::CacheCodec, new_cache::snapshot::SnapshotValidationResult,
};

#[cacheable]
#[derive(Debug)]
struct CacheValidatorData {
  rspack_pkg_version: String,
  cache_version: String,
  target_os: String,
  root_names: BTreeSet<String>,
  configured_build_dependencies: RootedPathSet,
  build_dependencies: RootedPathSet,
  build_dependencies_snapshot: Option<Snapshot>,
}

impl CacheValidatorData {
  fn new(
    rspack_pkg_version: String,
    cache_version: String,
    target_os: String,
    root_names: BTreeSet<String>,
    configured_build_dependencies: RootedPathSet,
  ) -> Self {
    Self {
      rspack_pkg_version,
      cache_version,
      target_os,
      root_names,
      configured_build_dependencies,
      build_dependencies: Default::default(),
      build_dependencies_snapshot: None,
    }
  }

  fn has_same_version(&self, other: &Self) -> bool {
    self.rspack_pkg_version == other.rspack_pkg_version
      && self.cache_version == other.cache_version
      && self.target_os == other.target_os
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CacheValidatorResult {
  Valid,
  InvalidVersion,
  InvalidRoots,
  InvalidBuildDependencies,
  InvalidError,
}

#[derive(Debug)]
pub(super) struct CacheValidator {
  data: Mutex<CacheValidatorData>,
  codec: Arc<CacheCodec>,
  file_system_info: Option<FileSystemInfo>,
  root_table: Arc<RootTable>,
  logger: Arc<InfrastructureLogger>,
}

impl CacheValidator {
  pub(super) fn new(
    rspack_pkg_version: String,
    cache_version: String,
    configured_build_dependencies: InternedPathSet,
    codec: Arc<CacheCodec>,
    file_system_info: Option<FileSystemInfo>,
    root_table: Arc<RootTable>,
    logger: Arc<InfrastructureLogger>,
  ) -> Self {
    let root_names = root_table.effective_root_names().clone();
    let configured_build_dependencies = configured_build_dependencies
      .into_iter()
      .map(|path| root_table.to_rooted_interned(&path))
      .collect();
    Self {
      data: Mutex::new(CacheValidatorData::new(
        rspack_pkg_version,
        cache_version,
        std::env::consts::OS.to_string(),
        root_names,
        configured_build_dependencies,
      )),
      codec,
      file_system_info,
      root_table,
      logger,
    }
  }

  pub(super) fn build_dependencies_to_track(
    &self,
    dependencies: InternedPathSet,
  ) -> Option<InternedPathSet> {
    self.file_system_info.as_ref().map(|_| dependencies)
  }

  pub(super) fn matches_cache_version(&self, version: &str) -> bool {
    self.data().cache_version == version
  }

  fn data(&self) -> MutexGuard<'_, CacheValidatorData> {
    self.data.lock().expect("should lock")
  }

  /// See webpack's persistent build snapshot validation:
  /// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/cache/PackFileCacheStrategy.js#L1345-L1429
  pub(super) async fn validate(&self, data: Option<&[u8]>) -> Result<CacheValidatorResult> {
    let Some(data) = data else {
      return Ok(CacheValidatorResult::InvalidError);
    };
    let validator = self.codec.decode::<CacheValidatorData>(data)?;
    if !validator.has_same_version(&self.data()) {
      return Ok(CacheValidatorResult::InvalidVersion);
    }
    if validator.root_names != self.data().root_names {
      return Ok(CacheValidatorResult::InvalidRoots);
    }
    let Some(file_system_info) = &self.file_system_info else {
      return Ok(CacheValidatorResult::Valid);
    };
    let Some(build_dependencies_snapshot) = &validator.build_dependencies_snapshot else {
      return Ok(CacheValidatorResult::InvalidError);
    };
    if validator.configured_build_dependencies != self.data().configured_build_dependencies {
      return Ok(CacheValidatorResult::InvalidBuildDependencies);
    }
    let start = self.logger.time("check build dependencies");
    let validation = file_system_info
      .check_snapshot_valid(build_dependencies_snapshot)
      .await;
    self.logger.time_end(start);
    let validation = validation?;
    Ok(match validation {
      SnapshotValidationResult::Valid => {
        *self.data() = validator;
        CacheValidatorResult::Valid
      }
      SnapshotValidationResult::Invalid { .. } => CacheValidatorResult::InvalidBuildDependencies,
    })
  }

  /// See webpack's build dependency resolution and snapshot persistence:
  /// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/cache/PackFileCacheStrategy.js#L1510-L1625
  pub(super) async fn update(
    &self,
    new_build_dependencies: Option<InternedPathSet>,
  ) -> Result<Option<Vec<u8>>> {
    let Some(file_system_info) = &self.file_system_info else {
      return Ok(Some(self.codec.encode(&*self.data())?));
    };
    let Some(mut new_build_dependencies) = new_build_dependencies else {
      return Ok(None);
    };
    {
      let data = self.data();
      new_build_dependencies.retain(|path| {
        let rooted = self.root_table.to_rooted_interned(path);
        !data.build_dependencies.contains(&rooted)
      });
      if new_build_dependencies.is_empty() && data.build_dependencies_snapshot.is_some() {
        return Ok(None);
      }
    }

    self.logger.debug(format!(
      "Capturing build dependencies... ({} dependencies)",
      new_build_dependencies.len()
    ));
    let start = self.logger.time("resolve build dependencies");
    let resolved = file_system_info
      .resolve_build_dependencies(new_build_dependencies.iter().cloned())
      .await;
    self.logger.time_end(start);

    let start = self.logger.time("snapshot build dependencies");
    let snapshot = file_system_info
      .create_snapshot(
        None,
        &resolved.files,
        &resolved.contexts,
        &resolved.missing,
        file_system_info.build_dependencies_strategy(),
      )
      .await;
    self.logger.time_end(start);
    let snapshot = snapshot?;
    let mut data = self.data();
    data.build_dependencies_snapshot = Some(
      if let Some(current) = data.build_dependencies_snapshot.take() {
        file_system_info.merge_snapshots(current, snapshot)
      } else {
        snapshot
      },
    );
    data.build_dependencies.extend(
      new_build_dependencies
        .iter()
        .map(|path| self.root_table.to_rooted_interned(path)),
    );
    Ok(Some(self.codec.encode(&*data)?))
  }
}
