import binding from '@rspack/binding';
import * as liteTapable from '@rspack/lite-tapable';
import { describe, expect, it } from 'rstack/test';
import { encodeBuildInfoExtras, hydrateBuildInfo } from '../src/BuildInfo';
import type { Compiler } from '../src/Compiler';
import { markParallelCompiler } from '../src/loader-runner/parallel';
import type { Module } from '../src/Module';
import { createCompilationHooksRegisters } from '../src/taps/compilation';
import {
  COMMIT_CUSTOM_FIELDS_SYMBOL,
  MODULE_BUILD_INFO_SYMBOL,
} from '../src/util/symbols';

describe('registerCompilationBuildModuleTaps buildInfo sync', () => {
  const createBuildModuleTap = (markParallel: boolean) => {
    const buildModule = new liteTapable.SyncHook<[Module]>(['module']);
    const compiler = {
      __internal__get_compilation: () => ({
        hooks: { buildModule },
      }),
    } as unknown as Compiler;
    if (markParallel) {
      markParallelCompiler(compiler);
    }

    let tapFn:
      ((module: Module, hasParallelLoaders: boolean) => void) | undefined;
    createCompilationHooksRegisters(
      () => compiler,
      ((
        registerKind: binding.RegisterJsTapKind,
        _getHook: () => unknown,
        createTap: (queried: typeof buildModule) => typeof tapFn,
      ) => {
        if (registerKind === binding.RegisterJsTapKind.CompilationBuildModule) {
          tapFn = createTap(buildModule);
        }
        return () => [];
      }) as Parameters<typeof createCompilationHooksRegisters>[1],
      (() => () => []) as Parameters<typeof createCompilationHooksRegisters>[2],
    );

    return { buildModule, tapFn: tapFn! };
  };

  it('commits custom buildInfo fields only for modules with parallel loaders', () => {
    const { buildModule, tapFn } = createBuildModuleTap(true);
    let commits = 0;

    buildModule.tap('TestPlugin', (module) => {
      const target = module as unknown as Record<PropertyKey, unknown> & {
        buildInfo: Record<PropertyKey, unknown>;
      };
      const cyclic: Record<string, unknown> = { label: 'cyclic' };
      cyclic.self = cyclic;
      target.buildInfo.cyclic = cyclic;
      target[MODULE_BUILD_INFO_SYMBOL] = target.buildInfo;
    });

    const createMockModule = () => {
      const buildInfo: Record<PropertyKey, unknown> = {
        [COMMIT_CUSTOM_FIELDS_SYMBOL]() {
          commits++;
        },
      };
      return { buildInfo } as unknown as Module;
    };

    const mainOnlyModule = createMockModule();
    tapFn(mainOnlyModule, false);
    expect(commits).toBe(0);
    expect(
      (mainOnlyModule as unknown as { buildInfo: { cyclic: any } }).buildInfo
        .cyclic.self,
    ).toBe(
      (mainOnlyModule as unknown as { buildInfo: { cyclic: any } }).buildInfo
        .cyclic,
    );

    const parallelModule = createMockModule();
    tapFn(parallelModule, true);
    expect(commits).toBe(1);
  });

  it('skips committing when the compiler has no parallel-v2 loaders registered', () => {
    const { buildModule, tapFn } = createBuildModuleTap(false);
    let commits = 0;

    buildModule.tap('TestPlugin', (module) => {
      const target = module as unknown as Record<PropertyKey, unknown> & {
        buildInfo: Record<PropertyKey, unknown>;
      };
      target.buildInfo.fromBuildModule = 'hook';
      target[MODULE_BUILD_INFO_SYMBOL] = target.buildInfo;
    });

    const module = {
      buildInfo: {
        [COMMIT_CUSTOM_FIELDS_SYMBOL]() {
          commits++;
        },
      },
    } as unknown as Module;

    tapFn(module, true);
    expect(commits).toBe(0);
  });
});

describe('hydrateBuildInfo', () => {
  it('tracks untouched lazy extras via keepKeys and handles overwrite and full deletion', () => {
    const rawTarget = {} as Record<string, unknown>;
    const hydrated = hydrateBuildInfo(
      rawTarget as binding.BuildInfo,
      undefined,
      ['untouched', 'overwritten', 'deleted'],
    ) as Record<string, unknown>;

    expect(Object.keys(hydrated)).toEqual([
      'untouched',
      'overwritten',
      'deleted',
    ]);
    // Overwriting triggers lazy setter without calling Rust getter.
    hydrated.overwritten = 'updated';
    delete hydrated.deleted;

    const encoded = encodeBuildInfoExtras(hydrated);
    expect(encoded).toEqual({
      keepKeys: ['untouched'],
      bufferKeys: undefined,
      bufferValues: undefined,
      jsonKeys: ['overwritten'],
      jsonValues: ['"updated"'],
    });

    // Deleting every custom key returns undefined; commitCustomFieldsToRust still invokes
    // buildInfoCommitExtras with empty args so Rust clears any previously stored extras.
    delete hydrated.untouched;
    delete hydrated.overwritten;
    expect(encodeBuildInfoExtras(hydrated)).toBeUndefined();
  });

  it('hydrates inlineJson eagerly alongside lazy extraKeys and handles __proto__ safely', () => {
    const rawTarget = {} as Record<string, unknown>;
    const hydrated = hydrateBuildInfo(
      rawTarget as binding.BuildInfo,
      '{"small":"ok","__proto__":{"polluted":true}}',
      ['lazyBig'],
    ) as Record<string, unknown>;

    expect(hydrated.small).toBe('ok');
    expect(Object.hasOwn(hydrated, '__proto__')).toBe(true);
    expect(hydrated.__proto__).toEqual({ polluted: true });
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(Object.keys(hydrated)).toEqual(['small', '__proto__', 'lazyBig']);

    const encoded = encodeBuildInfoExtras(hydrated);
    expect(encoded?.keepKeys).toEqual(['lazyBig']);
    expect(encoded?.jsonKeys).toEqual(['small', '__proto__']);
  });
});
