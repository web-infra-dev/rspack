#![cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]

use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathMap};

use crate::paths::{normalize_dir_path, owner_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedWatch<T> {
  pub(crate) root: InternedPath,
  pub(crate) recursive: bool,
  pub(crate) items: Vec<(T, InternedPath)>,
}

struct TreeNode<T> {
  target: InternedPath,
  parent: Option<usize>,
  children: Vec<usize>,
  entries: usize,
  active: bool,
  merged: bool,
  values: Vec<T>,
  checked: bool,
}

fn subtract_entries_up<T>(nodes: &mut [TreeNode<T>], mut cur: Option<usize>, delta: usize) {
  while let Some(idx) = cur {
    nodes[idx].entries = nodes[idx].entries.saturating_sub(delta);
    cur = nodes[idx].parent;
  }
}

/// Port of watchpack's `reducePlan`: greedily merges sibling watch directories
/// under a shared parent with `recursive = true` until active watch count drops
/// to `limit`, while lazily detaching symlinked subtrees so recursive OS
/// watches never span across symlinks.
pub(crate) fn reduce_plan<T, F>(
  plan: Vec<(InternedPath, Vec<T>)>,
  limit: usize,
  mut is_symlink: F,
) -> Vec<PlannedWatch<T>>
where
  F: FnMut(&InternedPath) -> bool,
{
  if plan.is_empty() {
    return Vec::new();
  }
  let limit = limit.max(1);

  let mut grouped: InternedPathMap<Vec<T>> = InternedPathMap::default();
  for (raw_path, values) in plan {
    let target = normalize_dir_path(&raw_path);
    grouped.entry(target).or_default().extend(values);
  }
  let mut initial: Vec<(InternedPath, Vec<T>)> = grouped.into_iter().collect();
  initial.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

  let mut nodes: Vec<TreeNode<T>> = Vec::with_capacity(initial.len() * 2);
  let mut node_by_path: InternedPathMap<usize> = InternedPathMap::default();
  for (target, values) in initial {
    let idx = nodes.len();
    node_by_path.insert(target.clone(), idx);
    nodes.push(TreeNode {
      target,
      parent: None,
      children: Vec::new(),
      entries: 1,
      active: true,
      merged: false,
      values,
      checked: false,
    });
  }

  let mut current_count = nodes.len();

  // Build parent chains incrementally so newly created parents also link to their ancestors.
  let mut idx = 0;
  while idx < nodes.len() {
    let target = nodes[idx].target.clone();
    let child_entries = nodes[idx].entries;
    if let Some(parent_path) = owner_path(&target)
      && parent_path != target
    {
      if let Some(&parent_idx) = node_by_path.get(&parent_path) {
        nodes[idx].parent = Some(parent_idx);
        nodes[parent_idx].children.push(idx);
        let mut cur = Some(parent_idx);
        while let Some(p) = cur {
          nodes[p].entries += child_entries;
          cur = nodes[p].parent;
        }
      } else {
        let parent_idx = nodes.len();
        nodes[idx].parent = Some(parent_idx);
        node_by_path.insert(parent_path.clone(), parent_idx);
        nodes.push(TreeNode {
          target: parent_path,
          parent: None,
          children: vec![idx],
          entries: child_entries,
          active: false,
          merged: false,
          values: Vec::new(),
          checked: false,
        });
      }
    }
    idx += 1;
  }

  if current_count > limit {
    let mut in_candidates = vec![false; nodes.len()];
    let mut candidates = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
      if node.parent.is_none() || node.children.is_empty() {
        continue;
      }
      if node.children.len() == 1 && !node.active {
        continue;
      }
      in_candidates[i] = true;
      candidates.push(i);
    }

    let cost_bias = (limit as f64) * 0.3;
    while current_count > limit {
      let over_limit = (current_count - limit) as f64;
      let mut best: Option<usize> = None;
      let mut best_cost = f64::INFINITY;
      for &cand in &candidates {
        if !in_candidates[cand] {
          continue;
        }
        if nodes[cand].children.len() == 1 && !nodes[cand].active {
          continue;
        }
        let entries = nodes[cand].entries;
        if entries <= 1 {
          continue;
        }
        let diff = (entries as f64) - 1.0 - over_limit;
        let cost = if diff >= 0.0 { diff } else { -diff + cost_bias };
        if cost < best_cost {
          best = Some(cand);
          best_cost = cost;
          if cost == 0.0 {
            break;
          }
        }
      }

      let Some(best_idx) = best else {
        break;
      };

      // Check `best_idx` itself and its descendants lazily: symlinks cannot be
      // merged as recursive roots or merged across from an ancestor.
      if !nodes[best_idx].checked {
        nodes[best_idx].checked = true;
        if is_symlink(&nodes[best_idx].target) {
          in_candidates[best_idx] = false;
          if let Some(parent_idx) = nodes[best_idx].parent.take() {
            nodes[parent_idx].children.retain(|&c| c != best_idx);
            let entries = nodes[best_idx].entries;
            subtract_entries_up(&mut nodes, Some(parent_idx), entries);
          }
          continue;
        }
      }
      let mut symlinks = Vec::new();
      let mut queue: VecDeque<usize> = nodes[best_idx].children.iter().copied().collect();
      while let Some(node_idx) = queue.pop_front() {
        if nodes[node_idx].checked {
          continue;
        }
        nodes[node_idx].checked = true;
        if is_symlink(&nodes[node_idx].target) {
          symlinks.push(node_idx);
        } else {
          queue.extend(nodes[node_idx].children.iter().copied());
        }
      }

      if !symlinks.is_empty() {
        for sym_idx in symlinks {
          in_candidates[sym_idx] = false;
          let Some(parent_idx) = nodes[sym_idx].parent.take() else {
            continue;
          };
          nodes[parent_idx].children.retain(|&c| c != sym_idx);
          let entries = nodes[sym_idx].entries;
          subtract_entries_up(&mut nodes, Some(parent_idx), entries);
        }
        continue;
      }

      let reduction = nodes[best_idx].entries - 1;
      nodes[best_idx].active = true;
      nodes[best_idx].merged = true;
      nodes[best_idx].entries = 1;
      in_candidates[best_idx] = false;
      current_count -= reduction;
      let parent_of_best = nodes[best_idx].parent;
      subtract_entries_up(&mut nodes, parent_of_best, reduction);

      let mut deactivate: VecDeque<usize> = nodes[best_idx].children.iter().copied().collect();
      while let Some(child_idx) = deactivate.pop_front() {
        nodes[child_idx].active = false;
        nodes[child_idx].merged = false;
        nodes[child_idx].entries = 0;
        in_candidates[child_idx] = false;
        deactivate.extend(nodes[child_idx].children.iter().copied());
      }
    }
  }

  let mut output = Vec::new();
  for root_idx in 0..nodes.len() {
    if !nodes[root_idx].active {
      continue;
    }
    let root = nodes[root_idx].target.clone();
    let recursive = nodes[root_idx].merged;
    let mut items = Vec::new();
    let mut queue = VecDeque::from([root_idx]);
    while let Some(node_idx) = queue.pop_front() {
      if node_idx != root_idx && nodes[node_idx].active {
        continue;
      }
      let target = nodes[node_idx].target.clone();
      for value in std::mem::take(&mut nodes[node_idx].values) {
        items.push((value, target.clone()));
      }
      queue.extend(nodes[node_idx].children.iter().copied());
    }
    output.push(PlannedWatch {
      root,
      recursive,
      items,
    });
  }
  output.sort_by(|a, b| a.root.as_str().cmp(b.root.as_str()));
  output
}
