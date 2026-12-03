import {
  type GlobalOptions,
  setGlobalOptions as publicSetGlobalOptions,
  rspack,
  type WorkerPoolOptions,
} from '@rspack/core';
import { afterEach, beforeEach, describe, expect, it } from 'rstack/test';
import type { Compiler } from '../../src/Compiler';
import {
  type ComposeJsUseOptions,
  createRawModuleRuleUses,
} from '../../src/config/adapterRuleUse';
import { setGlobalOptions } from '../../src/globalOptions';
import { getMaxWorkers, setMaxWorkers } from '../../src/loader-runner/service';

function createComposeOptions(): ComposeJsUseOptions {
  return {
    context: '/test',
    mode: 'none',
    experiments: {} as ComposeJsUseOptions['experiments'],
    compiler: {
      __internal__ruleSet: {
        references: new Map(),
      },
    } as unknown as Compiler,
    loaderCache: false,
  };
}

function resetWorkerPoolState(): void {
  setMaxWorkers(undefined);
  setMaxWorkers(undefined, true);
}

describe('Rule.use.parallel.maxWorkers', () => {
  beforeEach(resetWorkerPoolState);
  afterEach(resetWorkerPoolState);

  it('converts parallel metadata to boolean, warns once, and updates global maxWorkers safely', () => {
    const warnings: unknown[][] = [];
    const originalWarn = console.warn;
    console.warn = (...args: unknown[]) => {
      warnings.push(args);
    };

    try {
      // 1. Invalid rule (missing options: {}) must throw before warning or mutating maxWorkers
      expect(() =>
        createRawModuleRuleUses(
          [{ loader: 'foo-loader', parallel: { maxWorkers: 3 } }],
          'module.rules[0].use',
          createComposeOptions(),
        ),
      ).toThrow(/Rule\.use\.parallel/);
      expect(getMaxWorkers()).toBeUndefined();
      expect(warnings).toHaveLength(0);

      // 2. parallel: false and omitted parallel produce undefined metadata
      const [disabled] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: false, options: {} }],
        'module.rules[1].use',
        createComposeOptions(),
      );
      const [omitted] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', options: {} }],
        'module.rules[2].use',
        createComposeOptions(),
      );
      expect(disabled.metadata).toBeUndefined();
      expect(omitted.metadata).toBeUndefined();
      expect(getMaxWorkers()).toBeUndefined();
      expect(warnings).toHaveLength(0);

      // 3. parallel: true sets metadata.parallel to true without warning or setting maxWorkers
      const [enabled] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: true, options: {} }],
        'module.rules[3].use',
        createComposeOptions(),
      );
      expect(enabled.metadata?.parallel).toBe(true);
      expect(getMaxWorkers()).toBeUndefined();
      expect(warnings).toHaveLength(0);

      // 4. parallel: {} sets metadata.parallel to true without warning or setting maxWorkers
      const [emptyObject] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: {}, options: {} }],
        'module.rules[4].use',
        createComposeOptions(),
      );
      expect(emptyObject.metadata?.parallel).toBe(true);
      expect(getMaxWorkers()).toBeUndefined();
      expect(warnings).toHaveLength(0);

      // 5. parallel: { maxWorkers: 2 } emits deprecation warning once, sets global maxWorkers, and passes boolean true
      const [withMaxWorkers] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: { maxWorkers: 2 }, options: {} }],
        'module.rules[5].use',
        createComposeOptions(),
      );
      expect(withMaxWorkers.metadata?.parallel).toBe(true);
      expect(typeof withMaxWorkers.metadata?.parallel).toBe('boolean');
      expect(getMaxWorkers()).toBe(2);
      expect(warnings).toHaveLength(1);
      expect(String(warnings[0][0])).toContain('[Rspack Deprecation]');
      expect(String(warnings[0][0])).toContain(
        '`Rule.use.parallel.maxWorkers`',
      );
      expect(String(warnings[0][0])).toContain('rspack.setGlobalOptions');

      // 6. Fractional maxWorkers truncates toward zero
      const [truncated] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: { maxWorkers: 2.9 }, options: {} }],
        'module.rules[6].use',
        createComposeOptions(),
      );
      expect(truncated.metadata?.parallel).toBe(true);
      expect(getMaxWorkers()).toBe(2);
      expect(warnings).toHaveLength(1);

      // 7. Negative maxWorkers clamps to 1
      const [clamped] = createRawModuleRuleUses(
        [{ loader: 'foo-loader', parallel: { maxWorkers: -1 }, options: {} }],
        'module.rules[7].use',
        createComposeOptions(),
      );
      expect(clamped.metadata?.parallel).toBe(true);
      expect(getMaxWorkers()).toBe(1);

      // 8. 0, NaN, and Infinity are ignored without overwriting existing maxWorkers
      for (const invalidValue of [0, Number.NaN, Number.POSITIVE_INFINITY]) {
        const [ignored] = createRawModuleRuleUses(
          [
            {
              loader: 'foo-loader',
              parallel: { maxWorkers: invalidValue },
              options: {},
            },
          ],
          'module.rules[8].use',
          createComposeOptions(),
        );
        expect(ignored.metadata?.parallel).toBe(true);
        expect(getMaxWorkers()).toBe(1);
      }
    } finally {
      console.warn = originalWarn;
    }
  });
});

describe('rspack.setGlobalOptions', () => {
  beforeEach(resetWorkerPoolState);
  afterEach(resetWorkerPoolState);

  it('exports setGlobalOptions on rspack and as a named export', () => {
    expect(typeof publicSetGlobalOptions).toBe('function');
    expect(rspack.setGlobalOptions).toBe(publicSetGlobalOptions);

    const workerPool: WorkerPoolOptions = { maxWorkers: 2 };
    const options: GlobalOptions = { workerPool };
    publicSetGlobalOptions(options);
    publicSetGlobalOptions({ workerPool: { maxWorkers: undefined } });
  });

  it('sets, preserves on partial merge, and resets workerPool.maxWorkers', () => {
    expect(getMaxWorkers()).toBeUndefined();

    setGlobalOptions({ workerPool: { maxWorkers: 4 } });
    expect(getMaxWorkers()).toBe(4);

    // Partial updates without own `maxWorkers` preserve the previous value.
    setGlobalOptions({});
    expect(getMaxWorkers()).toBe(4);

    setGlobalOptions({ workerPool: undefined });
    expect(getMaxWorkers()).toBe(4);

    setGlobalOptions({ workerPool: {} });
    expect(getMaxWorkers()).toBe(4);

    // Explicit `maxWorkers: undefined` clears the setting.
    setGlobalOptions({ workerPool: { maxWorkers: undefined } });
    expect(getMaxWorkers()).toBeUndefined();
  });

  it('overrides deprecated Rule.use.parallel.maxWorkers and falls back when cleared', () => {
    createRawModuleRuleUses(
      [{ loader: 'foo-loader', parallel: { maxWorkers: 2 }, options: {} }],
      'module.rules[0].use',
      createComposeOptions(),
    );
    expect(getMaxWorkers()).toBe(2);

    setGlobalOptions({ workerPool: { maxWorkers: 4 } });
    expect(getMaxWorkers()).toBe(4);

    // Subsequent deprecated rules update only the fallback, not the explicit global option.
    createRawModuleRuleUses(
      [{ loader: 'foo-loader', parallel: { maxWorkers: 3 }, options: {} }],
      'module.rules[1].use',
      createComposeOptions(),
    );
    expect(getMaxWorkers()).toBe(4);

    // Clearing global option restores fallback to the deprecated value.
    setGlobalOptions({ workerPool: { maxWorkers: undefined } });
    expect(getMaxWorkers()).toBe(3);
  });

  it('validates options and workerPool.maxWorkers without mutating state', () => {
    setGlobalOptions({ workerPool: { maxWorkers: 4 } });

    for (const invalidOptions of [null, undefined, 'invalid', 123, true, []]) {
      expect(() =>
        // @ts-expect-error Exercise invalid top-level inputs supplied at runtime.
        setGlobalOptions(invalidOptions),
      ).toThrow(new TypeError('Expected global options to be an object.'));
      expect(getMaxWorkers()).toBe(4);
    }

    for (const invalidWorkerPool of [null, 'invalid', 4, []]) {
      expect(() =>
        // @ts-expect-error Exercise invalid workerPool inputs supplied at runtime.
        setGlobalOptions({ workerPool: invalidWorkerPool }),
      ).toThrow(
        new TypeError('Expected `workerPool` global option to be an object.'),
      );
      expect(getMaxWorkers()).toBe(4);
    }

    for (const invalidMaxWorkers of [
      0,
      -1,
      1.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      '4',
    ]) {
      expect(() =>
        setGlobalOptions({
          // @ts-expect-error Exercise invalid maxWorkers inputs supplied at runtime.
          workerPool: { maxWorkers: invalidMaxWorkers },
        }),
      ).toThrow(RangeError);
      expect(getMaxWorkers()).toBe(4);
    }
  });
});
