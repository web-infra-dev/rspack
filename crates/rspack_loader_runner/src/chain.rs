use std::ops::Range;

use smallvec::{SmallVec, smallvec};

use crate::{JavaScriptExecutionKind, LoaderExecutionKind, LoaderItem};

#[derive(Debug, PartialEq, Eq)]
pub struct LoaderChain {
  range: Range<u8>,
  kind: LoaderChainKind,
}

#[derive(Debug, PartialEq, Eq)]
enum LoaderChainKind {
  Cache { children: Range<u16> },
  JavaScript { children: Range<u16> },
  Execution(LoaderExecutionKind),
}

#[derive(Debug)]
pub(crate) struct LoaderChains {
  // A single cached JavaScript loader has cache, JavaScript, and main/parallel chains.
  chains: SmallVec<[LoaderChain; 3]>,
  root_chain_by_loader: SmallVec<[u8; 1]>,
  execution_chain_by_loader: SmallVec<[u16; 1]>,
}

impl LoaderChain {
  #[inline]
  fn execution(range: Range<u8>, kind: LoaderExecutionKind) -> Self {
    Self {
      range,
      kind: LoaderChainKind::Execution(kind),
    }
  }

  #[inline]
  fn javascript(range: Range<u8>) -> Self {
    Self {
      range,
      kind: LoaderChainKind::JavaScript { children: 0..0 },
    }
  }

  #[inline]
  fn cache(range: Range<u8>) -> Self {
    Self {
      range,
      kind: LoaderChainKind::Cache { children: 0..0 },
    }
  }

  #[inline]
  pub fn range(&self) -> Range<u8> {
    self.loader_range().clone()
  }

  #[inline]
  fn loader_range(&self) -> &Range<u8> {
    &self.range
  }

  #[inline]
  pub(crate) fn loader_indices(&self) -> Range<usize> {
    let range = self.loader_range();
    usize::from(range.start)..usize::from(range.end)
  }

  #[inline]
  pub fn start(&self) -> usize {
    usize::from(self.loader_range().start)
  }

  #[inline]
  pub fn end(&self) -> usize {
    usize::from(self.loader_range().end)
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.loader_range().len()
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.loader_range().is_empty()
  }

  #[inline]
  pub fn is_cache(&self) -> bool {
    matches!(&self.kind, LoaderChainKind::Cache { .. })
  }

  #[inline]
  pub fn is_javascript(&self) -> bool {
    matches!(
      &self.kind,
      LoaderChainKind::JavaScript { .. }
        | LoaderChainKind::Execution(LoaderExecutionKind::JavaScript(_))
    )
  }

  #[inline]
  pub fn execution_kind(&self) -> Option<LoaderExecutionKind> {
    match &self.kind {
      LoaderChainKind::Cache { .. } | LoaderChainKind::JavaScript { .. } => None,
      LoaderChainKind::Execution(kind) => Some(*kind),
    }
  }

  #[inline]
  pub fn javascript_kind(&self) -> Option<JavaScriptExecutionKind> {
    self
      .execution_kind()
      .and_then(LoaderExecutionKind::javascript_kind)
  }

  #[inline]
  pub fn is_main(&self) -> bool {
    self
      .execution_kind()
      .is_some_and(LoaderExecutionKind::is_main)
  }

  #[inline]
  pub fn is_parallel(&self) -> bool {
    self
      .execution_kind()
      .is_some_and(LoaderExecutionKind::is_parallel)
  }

  #[inline]
  fn is_javascript_group(&self) -> bool {
    matches!(&self.kind, LoaderChainKind::JavaScript { .. })
  }

  #[inline]
  fn children(&self) -> Option<&Range<u16>> {
    match &self.kind {
      LoaderChainKind::Cache { children } | LoaderChainKind::JavaScript { children } => {
        Some(children)
      }
      LoaderChainKind::Execution(_) => None,
    }
  }

  #[inline]
  fn set_children(&mut self, range: Range<u16>) {
    match &mut self.kind {
      LoaderChainKind::Cache { children } | LoaderChainKind::JavaScript { children } => {
        *children = range;
      }
      LoaderChainKind::Execution(_) => unreachable!("only composite chains have children"),
    }
  }
}

impl LoaderChains {
  pub(crate) fn new<Context: Send>(loaders: &[LoaderItem<Context>]) -> Self {
    plan_loader_chains(loaders)
  }

  #[inline]
  pub(crate) fn root_chain_index(&self, loader_index: usize) -> Option<usize> {
    self
      .root_chain_by_loader
      .get(loader_index)
      .copied()
      .filter(|index| *index != u8::MAX)
      .map(usize::from)
  }

  #[inline]
  pub(crate) fn root_chain(&self, loader_index: usize) -> Option<&LoaderChain> {
    self
      .root_chain_index(loader_index)
      .and_then(|index| self.chains.get(index))
  }

  pub(crate) fn execution_chain(&self, loader_index: usize) -> Option<&LoaderChain> {
    let chain_index = *self.execution_chain_by_loader.get(loader_index)?;
    if chain_index == u16::MAX {
      return None;
    }
    self.chains.get(usize::from(chain_index))
  }

  #[inline]
  pub(crate) fn children(&self, chain: &LoaderChain) -> &[LoaderChain] {
    match chain.children() {
      Some(children) => &self.chains[usize::from(children.start)..usize::from(children.end)],
      None => &[],
    }
  }
}

fn append_execution_chains<Context: Send>(
  loaders: &[LoaderItem<Context>],
  range: Range<usize>,
  chains: &mut SmallVec<[LoaderChain; 3]>,
  execution_chain_by_loader: &mut [u16],
) {
  let mut index = range.start;
  while index < range.end {
    let kind = loaders[index].execution_kind();
    let mut end = index + 1;
    let chain = if kind.is_javascript() {
      while end < range.end && loaders[end].execution_kind().is_javascript() {
        end += 1;
      }
      LoaderChain::javascript(index as u8..end as u8)
    } else {
      LoaderChain::execution(index as u8..end as u8, kind)
    };
    let chain_index = chains.len() as u16;
    chains.push(chain);
    execution_chain_by_loader[index..end].fill(chain_index);
    index = end;
  }
}

fn append_js_execution_chains<Context: Send>(
  loaders: &[LoaderItem<Context>],
  range: Range<usize>,
  chains: &mut SmallVec<[LoaderChain; 3]>,
) {
  let mut index = range.start;
  while index < range.end {
    let kind = loaders[index].execution_kind();
    debug_assert!(kind.is_javascript());
    let mut end = index + 1;
    while end < range.end && loaders[end].execution_kind() == kind {
      end += 1;
    }
    chains.push(LoaderChain::execution(index as u8..end as u8, kind));
    index = end;
  }
}

fn plan_loader_chains<Context: Send>(loaders: &[LoaderItem<Context>]) -> LoaderChains {
  debug_assert!(
    u8::try_from(loaders.len()).is_ok(),
    "loader chain supports at most {} loaders, got {}",
    u8::MAX,
    loaders.len()
  );
  let mut chains = SmallVec::<[LoaderChain; 3]>::with_capacity(loaders.len());
  let mut root_chain_by_loader = smallvec![u8::MAX; loaders.len()];
  let mut execution_chain_by_loader = smallvec![u16::MAX; loaders.len()];
  let mut index = 0;

  while index < loaders.len() {
    let root_chain_index = chains.len() as u8;
    if loaders[index].cache() {
      let mut end = index + 1;
      // A filtered loader needs its own cache boundary so its current input can
      // be checked before looking up a cached normal-chain result.
      if loaders[index].filter().is_none() {
        while end < loaders.len() && loaders[end].cache() && loaders[end].filter().is_none() {
          end += 1;
        }
      }
      let range = index..end;
      chains.push(LoaderChain::cache(index as u8..end as u8));
      root_chain_by_loader[range].fill(root_chain_index);
      index = end;
      continue;
    }

    let kind = loaders[index].execution_kind();
    let mut end = index + 1;
    let chain = if kind.is_javascript() {
      while end < loaders.len()
        && !loaders[end].cache()
        && loaders[end].execution_kind().is_javascript()
      {
        end += 1;
      }
      LoaderChain::javascript(index as u8..end as u8)
    } else {
      LoaderChain::execution(index as u8..end as u8, kind)
    };
    chains.push(chain);
    root_chain_by_loader[index..end].fill(root_chain_index);
    execution_chain_by_loader[index..end].fill(root_chain_index as u16);
    index = end;
  }

  let root_chain_count = chains.len();
  for root_chain_index in 0..root_chain_count {
    if !chains[root_chain_index].is_cache() {
      continue;
    }
    let range = chains[root_chain_index].loader_indices();
    let children_start = chains.len();
    append_execution_chains(loaders, range, &mut chains, &mut execution_chain_by_loader);
    let children_end = chains.len();
    chains[root_chain_index].set_children(children_start as u16..children_end as u16);
  }

  let execution_chain_count = chains.len();
  for chain_index in 0..execution_chain_count {
    if !chains[chain_index].is_javascript_group() {
      continue;
    }
    let range = chains[chain_index].loader_indices();
    let children_start = chains.len();
    append_js_execution_chains(loaders, range, &mut chains);
    let children_end = chains.len();
    chains[chain_index].set_children(children_start as u16..children_end as u16);
  }

  #[cfg(debug_assertions)]
  validate_loader_chain_plan(
    loaders,
    &chains,
    &root_chain_by_loader,
    &execution_chain_by_loader,
  );
  LoaderChains {
    chains,
    root_chain_by_loader,
    execution_chain_by_loader,
  }
}

#[cfg(debug_assertions)]
fn validate_loader_chain_plan<Context: Send>(
  loaders: &[LoaderItem<Context>],
  chains: &[LoaderChain],
  root_chain_by_loader: &[u8],
  execution_chain_by_loader: &[u16],
) {
  fn validate_js_children<Context: Send>(
    loaders: &[LoaderItem<Context>],
    chains: &[LoaderChain],
    parent_range: Range<usize>,
    children: &Range<u16>,
  ) {
    assert!(!children.is_empty());
    let children = &chains[usize::from(children.start)..usize::from(children.end)];
    let mut next_start = parent_range.start;
    let mut prev_kind: Option<LoaderExecutionKind> = None;
    for child in children {
      let child_range = child.loader_indices();
      assert_eq!(child_range.start, next_start);
      assert!(child_range.start < child_range.end);
      assert!(child_range.end <= parent_range.end);
      next_start = child_range.end;
      let kind = child
        .execution_kind()
        .expect("JavaScript children must be main or parallel execution chains");
      assert!(kind.is_javascript());
      assert!(
        loaders[child_range]
          .iter()
          .all(|loader| loader.execution_kind() == kind)
      );
      if let Some(prev_kind) = prev_kind {
        assert_ne!(prev_kind, kind);
      }
      prev_kind = Some(kind);
    }
    assert_eq!(next_start, parent_range.end);
  }

  assert_eq!(root_chain_by_loader.len(), loaders.len());
  assert_eq!(execution_chain_by_loader.len(), loaders.len());
  let root_chain_count = root_chain_by_loader
    .last()
    .filter(|index| **index != u8::MAX)
    .map_or(0, |index| usize::from(*index) + 1);
  let mut next_start = 0;

  for (root_chain_index, chain) in chains[..root_chain_count].iter().enumerate() {
    let range = chain.loader_indices();
    assert_eq!(range.start, next_start);
    assert!(range.start < range.end);
    assert!(range.end <= loaders.len());
    next_start = range.end;

    match &chain.kind {
      LoaderChainKind::Cache { children } => {
        assert!(loaders[range.clone()].iter().all(LoaderItem::cache));
        assert!(!children.is_empty());
        let children = &chains[usize::from(children.start)..usize::from(children.end)];
        let mut next_child_start = range.start;
        let mut prev_was_js = false;
        for child in children {
          let child_range = child.loader_indices();
          assert_eq!(child_range.start, next_child_start);
          assert!(child_range.start < child_range.end);
          assert!(child_range.end <= range.end);
          next_child_start = child_range.end;
          match &child.kind {
            LoaderChainKind::JavaScript {
              children: js_children,
            } => {
              assert!(!prev_was_js);
              assert!(
                loaders[child_range.clone()]
                  .iter()
                  .all(|loader| loader.execution_kind().is_javascript())
              );
              validate_js_children(loaders, chains, child_range, js_children);
              prev_was_js = true;
            }
            LoaderChainKind::Execution(LoaderExecutionKind::Native) => {
              assert_eq!(child_range.len(), 1);
              assert!(loaders[child_range.start].execution_kind().is_native());
              prev_was_js = false;
            }
            _ => panic!("cache children must be native or JavaScript execution chains"),
          }
        }
        assert_eq!(next_child_start, range.end);
      }
      LoaderChainKind::JavaScript { children } => {
        assert!(
          loaders[range.clone()]
            .iter()
            .all(|loader| !loader.cache() && loader.execution_kind().is_javascript())
        );
        validate_js_children(loaders, chains, range.clone(), children);
      }
      LoaderChainKind::Execution(LoaderExecutionKind::Native) => {
        assert_eq!(range.len(), 1);
        assert!(!loaders[range.start].cache());
        assert!(loaders[range.start].execution_kind().is_native());
      }
      LoaderChainKind::Execution(LoaderExecutionKind::JavaScript(_)) => {
        panic!("root chains must group JavaScript loaders under a JavaScript chain");
      }
    }

    for loader_index in range {
      assert_eq!(
        usize::from(root_chain_by_loader[loader_index]),
        root_chain_index
      );
      let chain_index = execution_chain_by_loader[loader_index];
      assert_ne!(chain_index, u16::MAX);
      let execution_chain = &chains[usize::from(chain_index)];
      assert!(execution_chain.range().contains(&(loader_index as u8)));
      assert!(matches!(
        execution_chain.kind,
        LoaderChainKind::JavaScript { .. }
          | LoaderChainKind::Execution(LoaderExecutionKind::Native)
      ));
    }
  }

  assert_eq!(next_start, loaders.len());
}
