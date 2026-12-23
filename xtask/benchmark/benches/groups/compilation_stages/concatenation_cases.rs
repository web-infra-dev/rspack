#![allow(clippy::unwrap_used)]

use rspack_core::{Compilation, ConcatenatedModule, OptimizationBailoutItem};
use rspack_fs::{MemoryFileSystem, WritableFileSystem};

const CONCAT_GROUPS: usize = 160;
const CONCAT_MODULES_PER_GROUP: usize = 12;
const CONCAT_SHARED_ROOTS: usize = 192;
const CONCAT_SHARED_MODULES: usize = 128;
const CONCAT_SHARED_WINDOW: usize = 16;
const CONCAT_LOCAL_MODULES_PER_ROOT: usize = 8;
const CONCAT_LAZY_PANELS_PER_ROOT: usize = 3;

#[derive(Clone, Copy)]
pub(super) enum ConcatenationBenchmarkCase {
  // One entry imports every chain, producing a single large group.
  SingleGroup,
  // Each async route absorbs its local chain and keeps its imports of shared modules.
  SharedRoots,
  // An eval blocker and lazy panels leave route entries ungrouped, so the
  // plugin also captures deferred bailout diagnostics for their imports.
  Bailouts,
}

impl ConcatenationBenchmarkCase {
  pub(super) fn name(self) -> &'static str {
    match self {
      Self::SingleGroup => "rust@create_concatenate_module",
      Self::SharedRoots => "rust@create_concatenate_module_shared_roots",
      Self::Bailouts => "rust@create_concatenate_module_bailouts",
    }
  }

  pub(super) async fn prepare(self, fs: &MemoryFileSystem) {
    match self {
      Self::SingleGroup => prepare_single_group(fs).await,
      Self::SharedRoots | Self::Bailouts => {
        prepare_shared_roots(fs, matches!(self, Self::Bailouts)).await;
      }
    }
  }

  pub(super) fn assert_result(self, compilation: &Compilation) {
    // Check the group shape and diagnostic path once, outside the timed hook.
    let (expected_groups, group_size) = match self {
      Self::SingleGroup => (1, 1 + CONCAT_GROUPS * (1 + CONCAT_MODULES_PER_GROUP)),
      Self::SharedRoots => (CONCAT_SHARED_ROOTS, 1 + CONCAT_LOCAL_MODULES_PER_ROOT),
      // Only the locals not shared with the lazy panels form a group.
      Self::Bailouts => (
        CONCAT_SHARED_ROOTS,
        CONCAT_LOCAL_MODULES_PER_ROOT - (CONCAT_LAZY_PANELS_PER_ROOT + 1),
      ),
    };
    let graph = compilation.get_module_graph();
    let mut groups = 0;
    for (_, module) in graph.modules() {
      if let Some(group) = module.downcast_ref::<ConcatenatedModule>() {
        assert_eq!(
          group.get_modules().len(),
          group_size,
          "{}: unexpected group size for {}",
          self.name(),
          group.get_root()
        );
        groups += 1;
      }
    }
    assert_eq!(
      groups,
      expected_groups,
      "{}: unexpected group count",
      self.name()
    );
    let has_deferred_bailouts = graph.modules().any(|(id, _)| {
      graph
        .get_optimization_bailout(id)
        .iter()
        .any(|item| matches!(item, OptimizationBailoutItem::Deferred { .. }))
    });
    assert_eq!(
      has_deferred_bailouts,
      matches!(self, Self::Bailouts),
      "{}: unexpected deferred bailouts",
      self.name()
    );
  }
}

async fn prepare_single_group(fs: &MemoryFileSystem) {
  fs.create_dir_all("/src".into()).await.unwrap();
  let mut root_imports = Vec::with_capacity(CONCAT_GROUPS);
  let mut root_values = Vec::with_capacity(CONCAT_GROUPS);

  for group in 0..CONCAT_GROUPS {
    let group_dir = format!("/src/group-{group}");
    fs.create_dir_all(group_dir.as_str().into()).await.unwrap();

    let mut group_imports = Vec::with_capacity(CONCAT_MODULES_PER_GROUP);
    let mut group_values = Vec::with_capacity(CONCAT_MODULES_PER_GROUP);

    for module in 0..CONCAT_MODULES_PER_GROUP {
      let file = format!("/src/group-{group}/module-{module}.js");
      let code = if module == 0 {
        format!("export const value = {group};")
      } else {
        format!(
          "import {{ value as prev }} from './module-{}.js'; export const value = prev + {};",
          module - 1,
          module
        )
      };
      fs.write(file.as_str().into(), code.as_bytes())
        .await
        .unwrap();
      group_imports.push(format!(
        "import {{ value as v{module} }} from './module-{module}.js';"
      ));
      group_values.push(format!("v{module}"));
    }

    let group_entry = format!(
      "{}\nexport default {};",
      group_imports.join("\n"),
      group_values.join(" + ")
    );
    fs.write(
      format!("/src/group-{group}/entry.js").as_str().into(),
      group_entry.as_bytes(),
    )
    .await
    .unwrap();

    root_imports.push(format!(
      "import g{group} from '/src/group-{group}/entry.js';"
    ));
    root_values.push(format!("g{group}"));
  }

  let entry = format!(
    "{}\nconsole.log({});",
    root_imports.join("\n"),
    root_values.join(" + ")
  );
  fs.write("/src/index.js".into(), entry.as_bytes())
    .await
    .unwrap();
}

async fn prepare_shared_roots(fs: &MemoryFileSystem, with_bailouts: bool) {
  fs.create_dir_all("/src/shared".into()).await.unwrap();
  fs.create_dir_all("/src/routes".into()).await.unwrap();

  for module in 0..CONCAT_SHARED_MODULES {
    let source = format!("export default {module};");
    fs.write(
      format!("/src/shared/shared-{module}.js").as_str().into(),
      source.as_bytes(),
    )
    .await
    .unwrap();
  }

  let mut route_imports = Vec::with_capacity(CONCAT_SHARED_ROOTS);
  for root in 0..CONCAT_SHARED_ROOTS {
    let route_dir = format!("/src/routes/route-{root}");
    fs.create_dir_all(route_dir.as_str().into()).await.unwrap();

    for module in 0..CONCAT_LOCAL_MODULES_PER_ROOT {
      let source = if module == 0 {
        format!("export default {root};")
      } else {
        format!(
          "import value from './local-{}.js'; export default value + {};",
          module - 1,
          module
        )
      };
      fs.write(
        format!("{route_dir}/local-{module}.js").as_str().into(),
        source.as_bytes(),
      )
      .await
      .unwrap();
    }

    let mut imports = vec![format!(
      "import local from './local-{}.js';",
      CONCAT_LOCAL_MODULES_PER_ROOT - 1
    )];
    let mut panels = String::new();
    if with_bailouts {
      imports.push("import './blocker.js';".to_string());
      let blocker_source = format!(
        "import value from './local-{}.js'; eval(''); console.log(value);",
        CONCAT_LOCAL_MODULES_PER_ROOT - 1
      );
      fs.write(
        format!("{route_dir}/blocker.js").as_str().into(),
        blocker_source.as_bytes(),
      )
      .await
      .unwrap();

      let mut lazy_imports = Vec::with_capacity(CONCAT_LAZY_PANELS_PER_ROOT);
      for panel in 0..CONCAT_LAZY_PANELS_PER_ROOT {
        let left = panel % CONCAT_LOCAL_MODULES_PER_ROOT;
        let right = (panel + 1) % CONCAT_LOCAL_MODULES_PER_ROOT;
        let source = format!(
          "import left from './local-{left}.js'; import right from './local-{right}.js'; export default left + right;"
        );
        fs.write(
          format!("{route_dir}/panel-{panel}.js").as_str().into(),
          source.as_bytes(),
        )
        .await
        .unwrap();
        lazy_imports.push(format!("import('./panel-{panel}.js')"));
      }
      panels = format!(
        "export const panels = Promise.all([{}]);\n",
        lazy_imports.join(", ")
      );
    }
    let mut values = vec!["local".to_string()];
    for offset in 0..CONCAT_SHARED_WINDOW {
      let module = (root + offset) % CONCAT_SHARED_MODULES;
      imports.push(format!(
        "import shared_{module} from '/src/shared/shared-{module}.js';"
      ));
      values.push(format!("shared_{module}"));
    }
    let source = format!(
      "{}\n{panels}export default {};",
      imports.join("\n"),
      values.join(" + ")
    );
    fs.write(
      format!("{route_dir}/entry.js").as_str().into(),
      source.as_bytes(),
    )
    .await
    .unwrap();
    route_imports.push(format!("import('/src/routes/route-{root}/entry.js')"));
  }

  let entry = format!(
    "Promise.all([{}]).then(routes => console.log(routes));",
    route_imports.join(",\n")
  );
  fs.write("/src/index.js".into(), entry.as_bytes())
    .await
    .unwrap();
}
