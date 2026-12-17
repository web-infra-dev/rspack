import { expect, it } from 'rstack/test';
import { smartGrouping, type GroupConfig } from '../../src/util/smartGrouping';

it('keeps repeated items when a rule returns duplicate keys', () => {
  const group: GroupConfig<string> = {
    getKeys: (name: string) => (name === 'a' ? ['x', 'x'] : undefined),
    createGroup: (_, children) => children.join(','),
  };

  expect(smartGrouping(['a', 'a', 'b', 'c'], [group])).toEqual([
    'a,a',
    'b',
    'c',
  ]);
});

it('keeps equal keys from different rules separate in first-seen order', () => {
  const group = (prefix: string): GroupConfig<string> => ({
    getKeys: (name: string) =>
      name.startsWith(prefix) ? ['shared'] : undefined,
    createGroup: (key, children) => key + ':' + children.join(','),
  });

  expect(
    smartGrouping(['b1', 'a1', 'b2', 'a2'], [group('a'), group('b')]),
  ).toEqual(['shared:b1,b2', 'shared:a1,a2']);
});

it('breaks ties inside a group in the original first-seen order', () => {
  const group: GroupConfig<string> = {
    getKeys: (name: string) =>
      name.endsWith('0') ? [name.charAt(0)] : ['outer', name.charAt(0)],
    createGroup: (key, children) => key + '(' + children.join(',') + ')',
  };

  expect(smartGrouping(['b0', 'a1', 'b1', 'a2', 'b2', 'c0'], [group])).toEqual([
    'outer(b(b1,b2),a(a1,a2))',
    'b0',
    'c0',
  ]);
});
