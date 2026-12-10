use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathMap};

use crate::watcher_manager::normalize_dir_path;

struct TreeNode {
  target: InternedPath,
  parent: Option<usize>,
  children: Vec<usize>,
  entries: usize,
  active: bool,
  has_value: bool,
  checked: bool,
}

/// Reduces a set of target directories into at most `limit` Watch Roots
/// (when possible without merging across filesystem roots), matching
/// Watchpack's `reducePlan.js`.
#[cfg_attr(not(feature = "testing"), allow(dead_code))]
pub fn reduce_plan(
  targets: impl IntoIterator<Item = InternedPath>,
  limit: usize,
) -> Vec<InternedPath> {
  reduce_plan_inner(targets, limit, None)
}

/// Reduces a set of target directories into Watch Roots, lazily calling
/// `is_symlink` on candidate merged directories so recursive roots never merge
/// across a symlinked directory.
pub fn reduce_plan_with_symlink_check<F>(
  targets: impl IntoIterator<Item = InternedPath>,
  limit: usize,
  mut is_symlink: F,
) -> Vec<InternedPath>
where
  F: FnMut(&InternedPath) -> bool,
{
  reduce_plan_inner(targets, limit, Some(&mut is_symlink))
}

fn reduce_plan_inner(
  targets: impl IntoIterator<Item = InternedPath>,
  limit: usize,
  mut is_symlink: Option<&mut dyn FnMut(&InternedPath) -> bool>,
) -> Vec<InternedPath> {
  let mut nodes: Vec<TreeNode> = Vec::new();
  let mut index_by_path: InternedPathMap<usize> = InternedPathMap::default();

  for raw in targets {
    let target = normalize_dir_path(&raw);
    if index_by_path.contains_key(&target) {
      continue;
    }
    let idx = nodes.len();
    index_by_path.insert(target.clone(), idx);
    nodes.push(TreeNode {
      target,
      parent: None,
      children: Vec::new(),
      entries: 1,
      active: true,
      has_value: true,
      checked: false,
    });
  }

  let mut current_count = nodes.len();
  if current_count <= limit {
    return nodes.into_iter().map(|node| node.target).collect();
  }

  // Build ancestor chains and propagate leaf entry counts upward.
  let mut idx = 0;
  while idx < nodes.len() {
    let parent_path = nodes[idx]
      .target
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)));
    if let Some(parent_path) = parent_path
      && parent_path != nodes[idx].target
    {
      let child_entries = nodes[idx].entries;
      if let Some(&parent_idx) = index_by_path.get(&parent_path) {
        nodes[idx].parent = Some(parent_idx);
        nodes[parent_idx].children.push(idx);
        let mut walk = Some(parent_idx);
        while let Some(cur) = walk {
          nodes[cur].entries += child_entries;
          walk = nodes[cur].parent;
        }
      } else {
        let parent_idx = nodes.len();
        index_by_path.insert(parent_path.clone(), parent_idx);
        nodes.push(TreeNode {
          target: parent_path,
          parent: None,
          children: vec![idx],
          entries: child_entries,
          active: false,
          has_value: false,
          checked: false,
        });
        nodes[idx].parent = Some(parent_idx);
      }
    }
    idx += 1;
  }

  let mut candidates = Vec::new();
  let mut in_candidates = vec![false; nodes.len()];
  for (id, node) in nodes.iter().enumerate() {
    if node.parent.is_none() || node.children.is_empty() {
      continue;
    }
    if node.children.len() == 1 && !node.has_value {
      continue;
    }
    candidates.push(id);
    in_candidates[id] = true;
  }

  let cost_bias = (limit as f64) * 0.3;
  while current_count > limit {
    let over_limit = (current_count - limit) as f64;
    let mut best_node: Option<usize> = None;
    let mut best_cost = f64::INFINITY;

    for &id in &candidates {
      if !in_candidates[id] || nodes[id].entries <= 1 {
        continue;
      }
      let diff = (nodes[id].entries - 1) as f64 - over_limit;
      let cost = if diff >= 0.0 { diff } else { -diff + cost_bias };
      if cost < best_cost {
        best_node = Some(id);
        best_cost = cost;
        if cost == 0.0 {
          break;
        }
      }
    }

    let Some(best) = best_node else {
      break;
    };

    if let Some(check_symlink) = is_symlink.as_deref_mut()
      && detach_symlink_subtrees(&mut nodes, best, check_symlink)
    {
      continue;
    }

    let reduction = nodes[best].entries - 1;
    nodes[best].active = true;
    nodes[best].entries = 1;
    in_candidates[best] = false;
    current_count -= reduction;

    let mut walk = nodes[best].parent;
    while let Some(cur) = walk {
      nodes[cur].entries -= reduction;
      walk = nodes[cur].parent;
    }

    let mut queue: VecDeque<usize> = nodes[best].children.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
      nodes[id].active = false;
      nodes[id].entries = 0;
      in_candidates[id] = false;
      for &child in &nodes[id].children {
        queue.push_back(child);
      }
    }
  }

  nodes
    .into_iter()
    .filter(|node| node.active)
    .map(|node| node.target)
    .collect()
}

fn detach_symlink_subtrees(
  nodes: &mut [TreeNode],
  best: usize,
  check_symlink: &mut dyn FnMut(&InternedPath) -> bool,
) -> bool {
  let mut symlinks = Vec::new();
  let mut queue: VecDeque<usize> = nodes[best].children.iter().copied().collect();
  while let Some(id) = queue.pop_front() {
    if nodes[id].checked {
      continue;
    }
    nodes[id].checked = true;
    if check_symlink(&nodes[id].target) {
      symlinks.push(id);
    } else {
      for &child in &nodes[id].children {
        queue.push_back(child);
      }
    }
  }

  if symlinks.is_empty() {
    return false;
  }

  for id in symlinks {
    let entries = nodes[id].entries;
    if let Some(parent_id) = nodes[id].parent.take() {
      nodes[parent_id].children.retain(|&child| child != id);
      let mut walk = Some(parent_id);
      while let Some(cur) = walk {
        nodes[cur].entries -= entries;
        walk = nodes[cur].parent;
      }
    }
  }
  true
}
