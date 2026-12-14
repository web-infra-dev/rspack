import type { JsLoaderDependencies } from '@rspack/binding';

export type LoaderDependencies = JsLoaderDependencies;

const DEPENDENCY_KEYS = [
  'fileDependencies',
  'contextDependencies',
  'missingDependencies',
  'buildDependencies',
] as const;

export const hasDependencyChanges = (
  added: LoaderDependencies,
  removed: LoaderDependencies,
): boolean =>
  DEPENDENCY_KEYS.some(
    (key) => added[key].length > 0 || removed[key].length > 0,
  );

type DependencyKey = (typeof DEPENDENCY_KEYS)[number];

type DependencySets = Partial<Record<DependencyKey, Set<string>>>;

const toNonEmptySet = (values?: string[]) =>
  values?.length ? new Set(values) : undefined;

const setsFrom = (dependencies?: LoaderDependencies): DependencySets => ({
  fileDependencies: toNonEmptySet(dependencies?.fileDependencies),
  contextDependencies: toNonEmptySet(dependencies?.contextDependencies),
  missingDependencies: toNonEmptySet(dependencies?.missingDependencies),
  buildDependencies: toNonEmptySet(dependencies?.buildDependencies),
});

const toArray = (set?: Set<string>) => (set ? Array.from(set) : []);

const arraysFrom = (sets: DependencySets): LoaderDependencies => ({
  fileDependencies: toArray(sets.fileDependencies),
  contextDependencies: toArray(sets.contextDependencies),
  missingDependencies: toArray(sets.missingDependencies),
  buildDependencies: toArray(sets.buildDependencies),
});

export class LoaderDependenciesState {
  readonly existing: LoaderDependencies;
  readonly #existingSets: DependencySets = {};
  readonly #addedSets: DependencySets;
  readonly #removedSets: DependencySets;

  constructor(
    existing: LoaderDependencies,
    added?: LoaderDependencies,
    removed?: LoaderDependencies,
  ) {
    this.existing = existing;
    this.#addedSets = setsFrom(added);
    this.#removedSets = setsFrom(removed);
  }

  #getExisting(key: DependencyKey): Set<string> {
    // Avoid copying existing dependencies into sets when they pass through unchanged.
    return (this.#existingSets[key] ??= new Set(this.existing[key]));
  }

  get added(): LoaderDependencies {
    return arraysFrom(this.#addedSets);
  }

  get removed(): LoaderDependencies {
    return arraysFrom(this.#removedSets);
  }

  resetChanges() {
    for (const key of DEPENDENCY_KEYS) {
      this.#addedSets[key]?.clear();
      this.#removedSets[key]?.clear();
    }
  }

  mergeChanges() {
    // Keep the change records until the root chain finishes on the Rust side.
    for (const key of DEPENDENCY_KEYS) {
      const added = this.#addedSets[key];
      const removed = this.#removedSets[key];
      if (!added?.size && !removed?.size) {
        continue;
      }

      // Delete first so re-added dependencies follow their new insertion order.
      // Pass existing as thisArg to avoid creating bound callbacks.
      const existing = this.#getExisting(key);
      removed?.forEach(existing.delete, existing);
      added?.forEach(existing.add, existing);

      const target = this.existing[key];
      target.length = 0;
      for (const dependency of existing) {
        target.push(dependency);
      }
    }
  }

  addDependencies(dependencies: LoaderDependencies) {
    for (const key of DEPENDENCY_KEYS) {
      for (const dependency of dependencies[key]) {
        this.add(key, dependency);
      }
    }
  }

  addFile(dependency: string) {
    this.add('fileDependencies', dependency);
  }

  addContext(dependency: string) {
    this.add('contextDependencies', dependency);
  }

  addMissing(dependency: string) {
    this.add('missingDependencies', dependency);
  }

  addBuild(dependency: string) {
    this.add('buildDependencies', dependency);
  }

  fileDependencies() {
    return this.get('fileDependencies');
  }

  contextDependencies() {
    return this.get('contextDependencies');
  }

  missingDependencies() {
    return this.get('missingDependencies');
  }

  clearDependencies() {
    this.clear('fileDependencies');
    this.clear('contextDependencies');
    this.clear('missingDependencies');
  }

  private add(key: DependencyKey, dependency: string) {
    // Additions win in get(), but keep removals to prevent caching this chain.
    const added = (this.#addedSets[key] ??= new Set());
    added.add(dependency);
  }

  private get(key: DependencyKey) {
    const removed = this.#removedSets[key];
    const dependencies = new Set<string>();
    for (const dependency of this.#getExisting(key)) {
      if (!removed?.has(dependency)) {
        dependencies.add(dependency);
      }
    }
    const added = this.#addedSets[key];
    if (added) {
      for (const dependency of added) {
        dependencies.add(dependency);
      }
    }
    return Array.from(dependencies);
  }

  private clear(key: DependencyKey) {
    const existing = this.#getExisting(key);
    if (existing.size) {
      const removed = (this.#removedSets[key] ??= new Set());
      for (const dependency of existing) {
        removed.add(dependency);
      }
    }
    this.#addedSets[key]?.clear();
  }
}
