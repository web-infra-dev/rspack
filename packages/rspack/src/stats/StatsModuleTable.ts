import type { JsStatsCompilation, ModuleSnapshot } from '@rspack/binding';

const TOP_LEVEL_MODULE_LIST = 1;

type ModuleSizeFields = { size: number; sizes: Record<string, number> };

class StatsModuleTable {
  readonly #modules: ModuleSnapshot[];
  readonly #data: JsStatsCompilation['moduleData'];
  readonly #topLevelModuleCount: number;

  constructor({ modules, moduleData }: JsStatsCompilation) {
    this.#modules = modules ?? [];
    this.#data = moduleData;
    this.#topLevelModuleCount =
      moduleData?.moduleRowOffsets[TOP_LEVEL_MODULE_LIST] ?? 0;
  }

  dependent(moduleRow: number): boolean | undefined {
    const code = this.#data?.dependent?.[moduleRow];
    return code ? code === 2 : undefined;
  }

  writeSizes(object: ModuleSizeFields, moduleRow: number): boolean {
    const data = this.#data;
    const sizes = data?.sizes;
    if (!sizes) return false;
    const snapshotIndex =
      moduleRow < this.#topLevelModuleCount
        ? moduleRow
        : data.snapshotIndices[moduleRow - this.#topLevelModuleCount];
    const { totals, ranges, sourceTypes, sourceTypeIds, sourceSizes } = sizes;
    const start = ranges[2 * snapshotIndex];
    const length = ranges[2 * snapshotIndex + 1];
    object.size = totals[snapshotIndex];
    switch (length) {
      case 0:
        object.sizes = {};
        break;
      case 1:
        object.sizes = {
          [sourceTypes[sourceTypeIds[start]]]: sourceSizes[start],
        };
        break;
      case 2:
        object.sizes = {
          [sourceTypes[sourceTypeIds[start]]]: sourceSizes[start],
          [sourceTypes[sourceTypeIds[start + 1]]]: sourceSizes[start + 1],
        };
        break;
      default: {
        const entries: Array<[string, number]> = new Array(length);
        for (let i = 0; i < length; i++) {
          const offset = start + i;
          entries[i] = [
            sourceTypes[sourceTypeIds[offset]],
            sourceSizes[offset],
          ];
        }
        object.sizes = Object.fromEntries(entries);
      }
    }
    return true;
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

  dependent(moduleRow = this.currentModuleRow): boolean | undefined {
    return moduleRow === undefined
      ? undefined
      : this.#table.dependent(moduleRow);
  }

  writeSizes(
    object: ModuleSizeFields,
    moduleRow = this.currentModuleRow,
  ): boolean {
    return moduleRow !== undefined && this.#table.writeSizes(object, moduleRow);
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
