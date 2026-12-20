// The source snippets and the graph share the same re-exports. Names
// before and after each export * appear on opposite sides of the route.
export const barrels = [
  {
    name: 'icons',
    before: ['Arrow', 'Cloud'],
    target: 'paths',
    after: ['Moon'],
  },
  {
    name: 'paths',
    before: ['Star'],
    target: 'bolt',
    after: ['Heart', 'Search'],
  },
] as const;

export const iconNames = [
  ...barrels[0].before,
  ...barrels[1].before,
  'Bolt',
  ...barrels[0].after,
  ...barrels[1].after,
] as const;

export type IconName = (typeof iconNames)[number];

export const shapes: Record<IconName, string> = {
  Arrow: 'M3 12h18m-8-8 8 8-8 8',
  Cloud: 'M6 19a4 4 0 0 1-1-8 7 7 0 0 1 14-1 4.5 4.5 0 0 1-1 9Z',
  Star: 'M12 2l3 6 7 1-5 5 1 7-6-3-6 3 1-7-5-5 7-1Z',
  Bolt: 'M14 2 4 14h7l-1 8 10-12h-7Z',
  Moon: 'M20 15A9 9 0 0 1 9 3a9.5 9.5 0 1 0 11 12Z',
  Heart: 'M12 21 3 12C-2 4 7 0 12 7 17 0 26 4 21 12Z',
  Search: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6',
};

// Path2D is only available in the browser.
const paths = new Map<IconName, Path2D>();
export function iconPath(name: IconName) {
  let path = paths.get(name);
  if (!path) {
    path = new Path2D(shapes[name]);
    paths.set(name, path);
  }
  return path;
}
