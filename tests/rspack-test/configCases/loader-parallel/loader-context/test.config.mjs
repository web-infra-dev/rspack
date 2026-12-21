import { join } from 'node:path';

export default {
  validate(stats) {
    const { compilation } = stats.stats[0];
    const origin = `parallel-loader|${join(import.meta.dirname, 'resource.js')}`;
    const entries = compilation.logging.get(origin);
    const timers = entries.filter((entry) => entry.type === 'time');
    expect(timers.map((entry) => entry.args[0])).toEqual(['work', 'work']);

    const childEntries = compilation.logging.get(`${origin}/child`);
    expect(childEntries).toHaveLength(1);
    expect(childEntries[0]).toMatchObject({
      type: 'info',
      args: ['child log'],
    });

    const emitted = compilation.assets['loader-emitted.txt'];
    expect(emitted).toBeDefined();
    expect(emitted.source().toString()).toBe('hello-from-worker');
  },
};
