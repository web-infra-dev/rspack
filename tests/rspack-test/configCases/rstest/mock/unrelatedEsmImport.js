import * as rs from './src/unrelated-esm.js';
import { helper as rstest } from './src/unrelated-esm.js';
import {
  defaultHoisted,
  defaultMock,
  namedHoisted,
  namedMock,
} from './src/unrelated-esm-default.js';
import { fooValue, hoistedValue } from './src/aliased-reexport-mock.js';

const namespaceMock = rs.mock();
const namespaceHoisted = rs.hoisted(() => ({ value: 'namespace-hoisted' })).value;
const aliasedMock = rstest.mock();
const aliasedHoisted = rstest.hoisted(() => ({ value: 'aliased-hoisted' })).value;

function shadowed() {
  const rs = {
    mock: () => 'shadowed-mock',
    hoisted: (fn) => fn(),
  };
  return [rs.mock(), rs.hoisted(() => 'shadowed-hoisted')];
}

it('does not error on unrelated ESM or shadowed bindings while preserving aliased re-exports', () => {
  expect(namespaceMock).toBe('namespace-mock');
  expect(namespaceHoisted).toBe('namespace-hoisted');
  expect(aliasedMock).toBe('aliased-mock');
  expect(aliasedHoisted).toBe('aliased-hoisted');
  expect(defaultMock).toBe('default-mock');
  expect(defaultHoisted).toBe('default-hoisted');
  expect(namedMock).toBe('named-mock');
  expect(namedHoisted).toBe('named-hoisted');
  expect(shadowed()).toEqual(['shadowed-mock', 'shadowed-hoisted']);
  expect(fooValue).toBe('aliased-reexport-mock');
  expect(hoistedValue).toBe('aliased-reexport-hoisted');
});
