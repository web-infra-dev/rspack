import * as rs from './src/unrelated-esm.js';
import { helper as rstest } from './src/unrelated-esm.js';

const namespaceMock = rs.mock();
const namespaceHoisted = rs.hoisted(() => 'namespace-hoisted');
const aliasedMock = rstest.mock();
const aliasedHoisted = rstest.hoisted(() => 'aliased-hoisted');

function shadowed() {
  const rs = {
    mock: () => 'shadowed-mock',
    hoisted: (fn) => fn(),
  };
  return [rs.mock(), rs.hoisted(() => 'shadowed-hoisted')];
}

it('does not treat unrelated namespace, aliased, or shadowed bindings as Rstest API', () => {
  expect(namespaceMock).toBe('namespace-mock');
  expect(namespaceHoisted).toBe('namespace-hoisted');
  expect(aliasedMock).toBe('aliased-mock');
  expect(aliasedHoisted).toBe('aliased-hoisted');
  expect(shadowed()).toEqual(['shadowed-mock', 'shadowed-hoisted']);
});
