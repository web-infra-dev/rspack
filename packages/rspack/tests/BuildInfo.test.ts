import binding from '@rspack/binding';
import * as liteTapable from '@rspack/lite-tapable';
import { describe, expect, it } from 'rstack/test';
import { hydrateBuildInfo } from '../src/BuildInfo';
import type { Compiler } from '../src/Compiler';
import { markParallelCompiler } from '../src/loader-runner/parallel';
import type { Module } from '../src/Module';
import { createCompilationHooksRegisters } from '../src/taps/compilation';
import { encodeExtras } from '../src/util/extrasSerializer';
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
  it('hydrates JSON and v8-serialized buffer extras onto target without prototype pollution', () => {
    const circular: Record<string, unknown> = { name: 'loop' };
    circular.self = circular;
    const loneSurrogate = '😀'.slice(0, 1);
    const encoded = encodeExtras({
      largeNumber: 2 ** 53,
      set: new Set(['a', 'b']),
      exactFloat: 1.5777777777770001,
      big: 9007199254740993n,
      loneSurrogate,
      circular,
    });
    expect(encoded?.keys).toEqual([
      'largeNumber',
      'set',
      'exactFloat',
      'big',
      'loneSurrogate',
      'circular',
    ]);
    expect(encoded?.jsonValues).toEqual([
      String(2 ** 53),
      '{}',
      '1.5777777777770001',
      '',
      JSON.stringify(loneSurrogate),
      '',
    ]);
    expect(encoded?.bufferValues?.map((v) => v !== undefined)).toEqual([
      false,
      true,
      false,
      true,
      false,
      true,
    ]);

    const target = {} as Record<string, unknown>;
    hydrateBuildInfo(
      target as binding.BuildInfo,
      encoded!.keys!,
      encoded!.keys!.map(
        (_, i) => encoded!.bufferValues?.[i] ?? encoded!.jsonValues![i],
      ),
    );

    expect(Object.keys(target)).toEqual([
      'largeNumber',
      'set',
      'exactFloat',
      'big',
      'loneSurrogate',
      'circular',
    ]);

    expect(typeof target.largeNumber).toBe('number');
    expect(target.largeNumber).toBe(2 ** 53);
    expect(target.exactFloat).toBe(1.5777777777770001);
    expect(target.loneSurrogate).toBe(loneSurrogate);
    expect(target.set).toEqual(new Set(['a', 'b']));
    expect(target.big).toBe(9007199254740993n);
    expect((target.circular as Record<string, unknown>).self).toBe(
      target.circular,
    );
  });
});
