import { join } from 'node:path';

export default {
  validate(stats) {
    const { compilation } = stats.stats[0];
    const { logging } = compilation;
    const origin = `parallel-loader|${join(import.meta.dirname, 'resource.js')}`;
    const entries = logging.get(origin);
    expect(entries).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ type: 'clear', args: undefined }),
        expect.objectContaining({
          type: 'info',
          args: ['loader context APIs are available'],
        }),
      ]),
    );
    const timers = entries.filter((entry) => entry.type === 'time');
    expect(timers.map((entry) => entry.args[0])).toEqual(['work', 'work']);
    for (const timer of timers) {
      expect(typeof timer.args[1]).toBe('number');
      expect(typeof timer.args[2]).toBe('number');
    }

    const childEntries = logging.get(`${origin}/child`);
    expect(childEntries).toHaveLength(1);
    expect(childEntries[0]).toMatchObject({
      type: 'info',
      args: ['child log', 'via-hook'],
    });
    expect(logging.has(`${origin}/blocked`)).toBe(false);

    const emitted = compilation.assets['loader-emitted.txt'];
    expect(emitted).toBeDefined();
    expect(emitted.source().toString()).toBe('hello-from-worker');

    const moduleEmitted = compilation.getAsset('module-emitted.txt');
    expect(moduleEmitted).toBeDefined();
    expect(moduleEmitted?.source.source().toString()).toBe(
      'hello-from-module-emit-file',
    );
    expect(moduleEmitted?.info?.immutable).toBe(true);
  },
  checkCache({ namespace, cold, restored }) {
    if (namespace !== '|Compilation/modules') return;

    // resource.js?diagnostic marks itself non-cacheable; index.js and resource.js are reused.
    expect(cold).toEqual({ hits: 0, misses: 3, reused: 0, stores: 3 });
    expect(restored).toEqual({ hits: 3, misses: 0, reused: 2, stores: 1 });
    return true;
  },
};
