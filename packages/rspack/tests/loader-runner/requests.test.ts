import { expect, it } from 'rstack/test';
import type { LoaderContext } from '../../src/config/adapterRuleUse';
import { defineLoaderRequestProperties } from '../../src/loader-runner/shared';

it('reads the current resource and includes only subsequent loaders', () => {
  const context = {
    loaders: [{ request: 'a' }, { request: 'b?x' }],
    loaderIndex: 0,
    resource: 'file.js?query#fragment',
  } as LoaderContext;
  defineLoaderRequestProperties(context);
  expect(context.remainingRequest).toBe('b?x!file.js?query#fragment');
  context.loaderIndex = 1;
  expect(context.remainingRequest).toBe('file.js?query#fragment');
  context.resource = '';
  expect(context.remainingRequest).toBe('');
  context.loaderIndex = 0;
  expect(context.remainingRequest).toBe('b?x!');
});
