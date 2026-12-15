/**
 * The following code is modified based on
 * https://github.com/webpack/webpack/tree/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/util
 *
 * MIT Licensed
 * Author Tobias Koppers @sokra
 * Copyright (c) JS Foundation and other contributors
 * https://github.com/webpack/webpack/blob/main/LICENSE
 */

type GroupOptions = {
  groupChildren?: boolean | undefined;
  force?: boolean | undefined;
  targetGroupCount?: number | undefined;
};

export type GroupConfig<T, R = T> = {
  getKeys: (arg0: any) => string[] | undefined;
  createGroup: (key: string, arg1: (T | R)[], arg2: T[]) => R;
  getOptions?: ((key: string, arg1: T[]) => GroupOptions) | undefined;
};

type Group<T, R> = {
  config: GroupConfig<T, R>;
  name: string;
  index: number;
  alreadyGrouped: boolean;
  lastItemIndex: number;
  items: Set<ItemWithGroups<T, R>> | undefined;
};

type ItemWithGroups<T, R> = {
  item: T;
  groups: Group<T, R>[];
};

function getGroupItems<T, R>(items: Set<ItemWithGroups<T, R>>): T[] {
  const result = new Array<T>(items.size);
  let index = 0;
  for (const entry of items) {
    result[index++] = entry.item;
  }
  return result;
}

export const smartGrouping = <T, R>(
  items: T[],
  groupConfigs: GroupConfig<T, R>[],
): (T | R)[] => {
  const itemsWithGroups: Set<ItemWithGroups<T, R>> = new Set();
  let groupCount = 0;
  const groupsByConfig = groupConfigs.map(() => new Map<string, Group<T, R>>());
  for (const item of items) {
    const itemIndex = itemsWithGroups.size;
    const groups: Group<T, R>[] = [];
    for (let i = 0; i < groupConfigs.length; i++) {
      const groupConfig = groupConfigs[i];
      const keys = groupConfig.getKeys(item);
      if (keys) {
        const groupsByName = groupsByConfig[i];
        for (const name of keys) {
          // A missing layer and "undefined" share a key, but keep the first raw name.
          const key = String(name);
          let group = groupsByName.get(key);
          if (group === undefined) {
            group = {
              config: groupConfig,
              name,
              index: groupCount++,
              alreadyGrouped: false,
              lastItemIndex: -1,
              items: undefined,
            };
            groupsByName.set(key, group);
          }
          // A rule can repeat keys, and the same item can appear at different positions.
          if (group.lastItemIndex !== itemIndex) {
            group.lastItemIndex = itemIndex;
            groups.push(group);
          }
        }
      }
    }
    itemsWithGroups.add({
      item,
      groups,
    });
  }

  const runGrouping = (
    itemsWithGroups: Set<ItemWithGroups<T, R>>,
  ): (T | R)[] => {
    const totalSize = itemsWithGroups.size;
    const activeGroups: Group<T, R>[] = [];
    for (const entry of itemsWithGroups) {
      for (const group of entry.groups) {
        if (group.alreadyGrouped) continue;
        const items = group.items;
        if (items === undefined) {
          group.items = new Set([entry]);
          activeGroups.push(group);
        } else {
          items.add(entry);
        }
      }
    }

    const groupMap: Map<
      Group<T, R>,
      {
        group: Group<T, R>;
        items: Set<ItemWithGroups<T, R>>;
        options: GroupOptions | false | undefined;
        used: boolean;
      }
    > = new Map();
    // Nested groups can encounter tied candidates in a different order.
    if (activeGroups.length < groupCount) {
      activeGroups.sort((a, b) => a.index - b.index);
    }
    for (const group of activeGroups) {
      if (group.items) {
        const items = group.items;
        group.items = undefined;
        groupMap.set(group, {
          group,
          items,
          options: undefined,
          used: false,
        });
      }
    }

    const results: (T | R)[] = [];
    for (;;) {
      let bestGroup: Group<T, R> | undefined;
      let bestGroupSize = -1;
      let bestGroupItems: Set<ItemWithGroups<T, R>> | undefined;
      let bestGroupOptions: GroupOptions | false | undefined;
      for (const state of groupMap.values()) {
        const { group, items, used } = state;
        let options = state.options;
        if (options === undefined) {
          const groupConfig = group.config;
          state.options = options =
            groupConfig.getOptions?.(group.name, getGroupItems(items)) || false;
        }

        const force = options !== false && options.force;
        if (!force) {
          if (bestGroupOptions !== false && bestGroupOptions?.force) continue;
          if (used) continue;
          if (items.size <= 1 || totalSize - items.size <= 1) {
            continue;
          }
        }
        const targetGroupCount =
          (options !== false && options.targetGroupCount) || 4;
        const sizeValue = force
          ? items.size
          : Math.min(
              items.size,
              (totalSize * 2) / targetGroupCount +
                itemsWithGroups.size -
                items.size,
            );
        if (
          sizeValue > bestGroupSize ||
          (force && (!bestGroupOptions || !bestGroupOptions.force))
        ) {
          bestGroup = group;
          bestGroupSize = sizeValue;
          bestGroupItems = items;
          bestGroupOptions = options;
        }
      }
      if (bestGroup === undefined || bestGroupItems === undefined) {
        break;
      }
      // Detach the selected set before removing its items from overlapping groups.
      groupMap.delete(bestGroup);
      const items = bestGroupItems;
      const options = bestGroupOptions;

      const groupChildren = !options || options.groupChildren !== false;

      for (const item of items) {
        itemsWithGroups.delete(item);
        // Remove all groups that items have from the map to not select them again
        for (const group of item.groups) {
          const state = groupMap.get(group);
          if (state !== undefined) {
            state.items.delete(item);
            if (state.items.size === 0) {
              groupMap.delete(group);
            } else {
              state.options = undefined;
              if (groupChildren) {
                state.used = true;
              }
            }
          }
        }
      }

      const key = bestGroup.name;
      const groupConfig = bestGroup.config;

      const allItems = getGroupItems(items);

      bestGroup.alreadyGrouped = true;
      const children = groupChildren ? runGrouping(items) : allItems;
      bestGroup.alreadyGrouped = false;

      results.push(groupConfig.createGroup(key, children, allItems));
    }
    for (const { item } of itemsWithGroups) {
      results.push(item);
    }
    return results;
  };
  return runGrouping(itemsWithGroups);
};
