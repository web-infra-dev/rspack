use super::*;

// A shared dependency can have thousands of importers. Capture each relevant
// module once before rewiring the graph. Only stats needs per-root explanations.
#[derive(Debug, Default)]
struct Facts {
  chunks: SmallVec<[ChunkUkey; 1]>,
  reason: Option<Arc<Cow<'static, str>>>,
  imports: Vec<Incoming>,
}

#[derive(Debug)]
struct Incoming {
  origin: Option<ModuleIdentifier>,
  unsupported: Option<&'static str>,
  condition: RuntimeCondition,
}

#[derive(Debug)]
struct Snapshot {
  facts: IdentifierMap<Facts>,
  names: FxHashMap<ChunkUkey, Option<Box<str>>>,
}

#[derive(Debug)]
struct Bailout {
  root: ModuleIdentifier,
  runtime: RuntimeSpec,
  snapshot: Arc<Snapshot>,
}

pub(super) fn record(
  compilation: &mut Compilation,
  nodes: &[topological::Node],
  groups: &[ConcatConfiguration],
  reasons: &IdentifierMap<Arc<Cow<'static, str>>>,
) {
  let grouped: IdentifierSet = groups
    .iter()
    .flat_map(|g| g.modules.iter().copied())
    .collect();
  let mg = compilation.get_module_graph();
  let artifact = &compilation.build_chunk_graph_artifact;
  let cg = &artifact.chunk_graph;
  let active = |edge: &ModuleGraphConnection, rt: Option<&RuntimeSpec>| {
    edge.is_target_active(
      mg,
      rt,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &compilation.exports_info_artifact,
    )
  };
  let roots: Vec<_> = nodes
    .par_iter()
    .filter_map(|node| {
      let root = node.id;
      if !node.can_be_root || grouped.contains(&root) {
        return None;
      }
      let runtime =
        RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(root, &artifact.chunk_by_ukey));
      let mut targets = mg
        .module_by_identifier(&root)
        .expect("root")
        .get_dependencies()
        .iter()
        .filter_map(|dep| {
          if !is_esm_dep_like(dep.as_ref()) {
            return None;
          }
          let edge = mg.connection_by_dependency_id(dep.id())?;
          let target = *edge.module_identifier();
          (target != root && active(edge, Some(&runtime))).then_some(target)
        })
        .collect::<Vec<_>>();
      targets.sort_unstable();
      targets.dedup();
      (!targets.is_empty()).then_some((root, runtime, targets))
    })
    .collect();
  if roots.is_empty() {
    return;
  }
  let targets: IdentifierSet = roots
    .iter()
    .flat_map(|(_, _, ids)| ids.iter().copied())
    .collect();
  let mut needed = targets.clone();
  for &target in &targets {
    if !reasons.contains_key(&target) {
      needed.extend(
        mg.get_incoming_connections(&target)
          .filter_map(|e| e.original_module_identifier),
      );
    }
  }
  needed.extend(roots.iter().map(|&(id, _, _)| id));
  let facts: IdentifierMap<_> = needed
    .into_par_iter()
    .map(|id| {
      let mut info = Facts {
        reason: reasons.get(&id).map(Arc::clone),
        ..Default::default()
      };
      if cg.get_number_of_module_chunks(id) == 0 {
        return (id, info);
      }
      info.chunks.extend(cg.get_module_chunks(id).iter().copied());
      if info.reason.is_none() {
        let runtime =
          RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
        let target = targets.contains(&id);
        for edge in mg.get_incoming_connections(&id) {
          let dep = mg.dependency_by_id(&edge.dependency_id);
          let unsupported = (!is_esm_dep_like(dep)).then(|| dep.dependency_type().as_str());
          if !target
            && unsupported.is_none()
            && !edge
              .original_module_identifier
              .is_some_and(|id| reasons.contains_key(&id))
          {
            continue;
          }
          let origin = edge.original_module_identifier;
          let condition = filter_runtime(Some(&runtime), |rt| {
            active(edge, rt)
              && origin.is_none_or(|mid| {
                cg.get_number_of_module_chunks(mid) > 0
                  && cg
                    .get_module_runtimes_iter(mid, &artifact.chunk_by_ukey)
                    .any(|r| rt.is_none_or(|rt| !rt.is_disjoint(r)))
              })
          });
          if !matches!(condition, RuntimeCondition::Boolean(false)) {
            info.imports.push(Incoming {
              origin,
              unsupported,
              condition,
            });
          }
        }
      }
      (id, info)
    })
    .collect();
  let mut names = FxHashMap::default();
  for info in facts.values() {
    for &key in &info.chunks {
      names.entry(key).or_insert_with(|| {
        artifact
          .chunk_by_ukey
          .expect_get(&key)
          .name()
          .map(Into::into)
      });
    }
  }
  let snapshot = Arc::new(Snapshot { facts, names });
  let mg = compilation.get_module_graph_mut();
  for (root, runtime, targets) in roots {
    let reason: Arc<dyn OptimizationBailoutReason> = Arc::new(Bailout {
      root,
      runtime,
      snapshot: Arc::clone(&snapshot),
    });
    mg.get_optimization_bailout_mut(&root)
      .extend(
        targets
          .into_iter()
          .map(|module| OptimizationBailoutItem::Deferred {
            module,
            reason: Arc::clone(&reason),
          }),
      );
  }
}

impl OptimizationBailoutReason for Bailout {
  fn message(
    &self,
    module: ModuleIdentifier,
    graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> String {
    let prefix = format!("ModuleConcatenation bailout: Cannot concat with {module}");
    let info = &self.snapshot.facts[&module];
    if let Some(reason) = &info.reason {
      return format!("{prefix}: {reason}");
    }
    let root = &self.snapshot.facts[&self.root];
    let readable = |id| {
      get_cached_readable_identifier(
        &id,
        graph,
        &compilation.module_static_cache,
        &compilation.options.context,
      )
    };
    let name = readable(module);
    let chunk_name = |key: &ChunkUkey| {
      self.snapshot.names[key]
        .as_deref()
        .unwrap_or("unnamed chunk(s)")
    };
    let missing = root
      .chunks
      .iter()
      .filter(|k| !info.chunks.contains(k))
      .map(chunk_name)
      .sorted_unstable()
      .collect::<Vec<_>>();
    if !missing.is_empty() {
      let chunks = info
        .chunks
        .iter()
        .map(chunk_name)
        .sorted_unstable()
        .join(", ");
      return format!(
        "{prefix}: Module {name} is not in the same chunk(s) (expected in chunk(s) {}, module is in chunk(s) {chunks})",
        missing.join(", ")
      );
    }
    let relevant = |edge: &Incoming| match &edge.condition {
      RuntimeCondition::Boolean(b) => *b,
      RuntimeCondition::Spec(s) => !s.is_disjoint(&self.runtime),
    };
    let mut others = IdentifierSet::default();
    for edge in info.imports.iter().filter(|e| relevant(e)) {
      let Some(origin) = edge.origin else {
        return format!("{prefix}: Module {name} is referenced");
      };
      if let RuntimeCondition::Spec(set) = &edge.condition
        && !self.runtime.is_subset(set)
      {
        return format!(
          "{prefix}: Module {name} is runtime-dependent referenced by these modules: {} (expected runtime {}, module is only referenced in {set})",
          readable(origin),
          self.runtime
        );
      }
      if origin != self.root && origin != module {
        others.insert(origin);
      }
    }
    let different = others
      .iter()
      .filter(|id| {
        !root
          .chunks
          .iter()
          .all(|k| self.snapshot.facts[*id].chunks.contains(k))
      })
      .map(|&id| readable(id))
      .sorted()
      .collect::<Vec<_>>();
    if !different.is_empty() {
      return format!(
        "{prefix}: Module {name} is referenced from different chunks by these modules: {}",
        different.join(", ")
      );
    }
    for id in std::iter::once(module).chain(others.into_iter().sorted_unstable()) {
      let fact = &self.snapshot.facts[&id];
      if let Some(reason) = &fact.reason {
        return format!("{prefix} because of {id}: {reason}");
      }
      let mut syntax: IdentifierMap<Vec<&'static str>> = IdentifierMap::default();
      for edge in &fact.imports {
        let Some(origin) = edge.origin else { continue };
        if origin == id || !relevant(edge) {
          continue;
        }
        if let Some(kind) = edge.unsupported {
          syntax.entry(origin).or_default().push(kind);
        } else if id != module
          && origin != self.root
          && let Some(reason) = self
            .snapshot
            .facts
            .get(&origin)
            .and_then(|f| f.reason.as_ref())
        {
          return format!("{prefix} because of {origin}: {reason}");
        }
      }
      if !syntax.is_empty() {
        let list = syntax
          .into_iter()
          .sorted_unstable_by_key(|(id, _)| *id)
          .map(|(id, deps)| {
            format!(
              "{} (referenced with {})",
              readable(id),
              deps.into_iter().sorted_unstable().join(",")
            )
          })
          .join(", ");
        return format!(
          "{prefix}: Module {} is referenced from these modules with unsupported syntax: {list}",
          readable(id)
        );
      }
    }
    prefix
  }
}
