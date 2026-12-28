import defer * as cjsNs from './cjs.cjs';
import defer * as cjsSymbolNs from './cjs-symbol.cjs';
import defer * as esmDefinePropertyNs from './esm-define-property.mjs';
import defer * as esmNs from './esm.mjs';
import defer * as esmOptimizedNs from './esm-optimized.mjs';
import defer * as flaggedCjsNs from './flagged-cjs.js';
import { evaluations } from './state.js';

const customSymbol = Symbol('custom');

function assertSymbolAccessDoesNotEvaluate(ns, expectedEvaluations) {
  const concatenated = [].concat(ns);
  expect(concatenated.length).toBe(1);
  expect(concatenated[0]).toBe(ns);
  expect(evaluations).toEqual(expectedEvaluations);
  expect(ns[Symbol.isConcatSpreadable]).toBeUndefined();
  expect(ns[Symbol.iterator]).toBeUndefined();
  expect(ns[customSymbol]).toBeUndefined();
  expect(customSymbol in ns).toBe(false);
  expect(Symbol.isConcatSpreadable in ns).toBe(false);
  expect(Object.getOwnPropertyDescriptor(ns, customSymbol)).toBeUndefined();
  expect(Reflect.defineProperty(ns, customSymbol, { value: 1 })).toBe(false);
  expect(Reflect.defineProperty(ns, Symbol.toStringTag, { value: 'x' })).toBe(
    false,
  );
  expect(Reflect.defineProperty(ns, 'then', { value: 1 })).toBe(false);
  expect(Object.prototype.toString.call(ns)).toBe('[object Deferred Module]');
  expect(Symbol.toStringTag in ns).toBe(true);
  expect(Object.getOwnPropertyDescriptor(ns, Symbol.toStringTag)).toEqual({
    value: 'Deferred Module',
    writable: false,
    enumerable: false,
    configurable: true,
  });
  expect(Object.hasOwn(ns, Symbol.toStringTag)).toBe(true);
  expect(Object.hasOwn(ns, customSymbol)).toBe(false);
  expect(evaluations).toEqual(expectedEvaluations);
  return concatenated;
}

it('should not evaluate deferred modules on Symbol access', () => {
  expect(evaluations).toEqual([]);

  const esmConcat = assertSymbolAccessDoesNotEvaluate(esmNs, []);
  expect(esmConcat[0].value).toBe(42);
  expect(esmNs.value).toBe(42);
  expect(evaluations).toEqual(['esm']);
  expect(esmNs[customSymbol]).toBeUndefined();
  expect([].concat(esmNs)[0]).toBe(esmNs);

  const cjsConcat = assertSymbolAccessDoesNotEvaluate(cjsNs, ['esm']);
  expect(cjsConcat[0].value).toBe(99);
  expect(cjsNs.default.value).toBe(99);
  expect(evaluations).toEqual(['esm', 'cjs']);
  expect(Object.keys(cjsNs).sort()).toEqual(['default', 'value']);
  expect(cjsNs[customSymbol]).toBeUndefined();
  expect([].concat(cjsNs)[0]).toBe(cjsNs);

  const flaggedConcat = assertSymbolAccessDoesNotEvaluate(flaggedCjsNs, [
    'esm',
    'cjs',
  ]);
  expect(flaggedConcat[0].value).toBe(77);
  expect(flaggedCjsNs.value).toBe(77);
  expect(evaluations).toEqual(['esm', 'cjs', 'flagged-cjs']);
  expect(flaggedCjsNs[customSymbol]).toBeUndefined();
  expect([].concat(flaggedCjsNs)[0]).toBe(flaggedCjsNs);
});

it('should preserve target descriptors after direct optimized evaluation', () => {
  const saved = [esmOptimizedNs][0];
  expect(Object.hasOwn(saved, '__esModule')).toBe(true);
  expect(evaluations).not.toContain('esm-optimized');

  expect(esmOptimizedNs.value).toBe(42);
  expect(evaluations).toContain('esm-optimized');

  expect(Object.hasOwn(saved, '__esModule')).toBe(true);
  expect(Object.getOwnPropertyDescriptor(saved, '__esModule')).toEqual({
    value: true,
    writable: false,
    enumerable: false,
    configurable: false,
  });
  expect(Object.hasOwn(saved, Symbol.toStringTag)).toBe(true);
  expect(Object.getOwnPropertyDescriptor(saved, Symbol.toStringTag)).toEqual({
    value: 'Module',
    writable: false,
    enumerable: false,
    configurable: false,
  });
  expect(Object.prototype.toString.call(saved)).toBe('[object Module]');
});

it('should read non-configurable target symbols without throwing after optimized evaluation', () => {
  const saved = [cjsSymbolNs][0];
  const preConcat = [].concat(saved);
  expect(preConcat.length).toBe(1);
  expect(preConcat[0]).toBe(saved);
  expect(Symbol.isConcatSpreadable in saved).toBe(false);
  expect(
    Object.getOwnPropertyDescriptor(saved, Symbol.isConcatSpreadable),
  ).toBeUndefined();
  expect(evaluations).not.toContain('cjs-symbol');

  expect(cjsSymbolNs.value).toBe(123);
  expect(evaluations).toContain('cjs-symbol');

  const postConcat = [].concat(saved);
  expect(postConcat.length).toBe(1);
  expect(postConcat[0]).toBe(saved);
  expect(saved[Symbol.isConcatSpreadable]).toBe(false);
  expect(Symbol.isConcatSpreadable in saved).toBe(true);
  expect(
    Object.getOwnPropertyDescriptor(saved, Symbol.isConcatSpreadable),
  ).toEqual({
    value: false,
    writable: false,
    enumerable: false,
    configurable: false,
  });
});

it('should evaluate deferred module on Reflect.defineProperty for __esModule', () => {
  expect(evaluations).not.toContain('esm-define-property');
  expect(
    Reflect.defineProperty(esmDefinePropertyNs, '__esModule', { value: true }),
  ).toBe(false);
  expect(evaluations).toContain('esm-define-property');
  expect(esmDefinePropertyNs.value).toBe(55);
});
