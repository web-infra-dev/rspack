import type { JsStatsCompilation, ModuleSnapshot } from '@rspack/binding';
import { getRawStatsReasons } from './StatsReasonTable';

const TOP_LEVEL_MODULE_LIST = 1;

class StatsModuleTable {
  readonly #modules: ModuleSnapshot[];
  readonly #data: JsStatsCompilation['moduleData'];
  readonly #topLevelModuleCount: number;
  readonly #factoryModules = new WeakMap<
    ModuleSnapshot,
    Map<number, ModuleSnapshot>
  >();
  readonly reasonTable: JsStatsCompilation['reasonTable'];

  constructor({ modules, moduleData, reasonTable }: JsStatsCompilation) {
    this.#modules = modules ?? [];
    this.#data = moduleData;
    this.reasonTable = reasonTable;
    this.#topLevelModuleCount =
      moduleData?.moduleRowOffsets[TOP_LEVEL_MODULE_LIST] ?? 0;
  }

  dependent(moduleRow: number): boolean | undefined {
    const code = this.#data?.dependent?.[moduleRow];
    return code ? code === 2 : undefined;
  }

  reasonViewId(moduleRow: number): number | undefined {
    return this.#data?.reasonViewIds?.[moduleRow];
  }

  moduleForFactory(module: ModuleSnapshot, moduleRow: number): ModuleSnapshot {
    const viewId = this.reasonViewId(moduleRow);
    if (viewId === undefined || !this.reasonTable) return module;
    let views = this.#factoryModules.get(module);
    if (!views) {
      views = new Map();
      this.#factoryModules.set(module, views);
    }
    const input = views.get(viewId);
    if (input) return input;
    const withReasons = {
      ...module,
      reasons: getRawStatsReasons(this.reasonTable, viewId),
    };
    views.set(viewId, withReasons);
    return withReasons;
  }

  usedExports(
    moduleRow: number,
  ): boolean | null | readonly string[] | undefined {
    const data = this.#data;
    if (!data?.usedExports) return undefined;
    const snapshotIndex =
      moduleRow < this.#topLevelModuleCount
        ? moduleRow
        : data.snapshotIndices[moduleRow - this.#topLevelModuleCount];
    const code = data.usedExports[snapshotIndex];
    if (!code) return undefined;
    if (code === 1) return null;
    if (code < 4) return code === 3;
    return data.exportLists![code - 4];
  }

  nestedModules(moduleRow: number): StatsModuleList | undefined {
    const listId = this.#data?.nestedModuleListIds?.[moduleRow];
    return listId ? this.list(listId) : undefined;
  }

  topLevel(): StatsModuleList {
    return this.list(TOP_LEVEL_MODULE_LIST);
  }

  list(listId: number): StatsModuleList {
    const data = this.#data;
    if (listId === 0 || !data) return new StatsModuleList(this, [], 0);
    const firstModuleRow = data.moduleRowOffsets[listId - 1];
    const endModuleRow = data.moduleRowOffsets[listId];
    if (listId === TOP_LEVEL_MODULE_LIST) {
      return new StatsModuleList(
        this,
        this.#modules.slice(0, endModuleRow),
        firstModuleRow,
      );
    }

    const modules: ModuleSnapshot[] = [];
    for (
      let moduleRow = firstModuleRow;
      moduleRow < endModuleRow;
      moduleRow++
    ) {
      const snapshotIndex =
        data.snapshotIndices[moduleRow - this.#topLevelModuleCount];
      modules.push(this.#modules[snapshotIndex]);
    }
    return new StatsModuleList(this, modules, firstModuleRow);
  }
}

export class StatsModuleList {
  readonly #table: StatsModuleTable;
  currentModuleRow: number | undefined;

  constructor(
    table: StatsModuleTable,
    readonly modules: ModuleSnapshot[],
    readonly firstModuleRow: number,
  ) {
    this.#table = table;
  }

  sourceOffsets(): number[] {
    const offsets: number[] = [];
    for (let listOffset = 0; listOffset < this.modules.length; listOffset++) {
      offsets.push(listOffset);
    }
    return offsets;
  }

  modulesForFactory(): ModuleSnapshot[] {
    if (!this.reasonTable) return this.modules;
    // Custom hooks see the raw reasons for this occurrence of a shared snapshot.
    return this.modules.map((module, index) =>
      this.#table.moduleForFactory(module, this.firstModuleRow + index),
    );
  }

  dependent(moduleRow = this.currentModuleRow): boolean | undefined {
    return moduleRow === undefined
      ? undefined
      : this.#table.dependent(moduleRow);
  }

  get reasonTable(): JsStatsCompilation['reasonTable'] {
    return this.#table.reasonTable;
  }

  reasonViewId(moduleRow = this.currentModuleRow): number | undefined {
    return moduleRow === undefined
      ? undefined
      : this.#table.reasonViewId(moduleRow);
  }

  usedExports(
    moduleRow = this.currentModuleRow,
  ): boolean | null | readonly string[] | undefined {
    return moduleRow === undefined
      ? undefined
      : this.#table.usedExports(moduleRow);
  }

  nestedModules(
    moduleRow = this.currentModuleRow,
  ): StatsModuleList | undefined {
    return moduleRow === undefined
      ? undefined
      : this.#table.nestedModules(moduleRow);
  }
}

const tables = new WeakMap<JsStatsCompilation, StatsModuleTable>();

export function getStatsModuleTable(stats: JsStatsCompilation) {
  let table = tables.get(stats);
  if (!table) {
    table = new StatsModuleTable(stats);
    tables.set(stats, table);
  }
  return table;
}
