import * as rs from './src/unrelated-api.cjs';
import rstest from './src/unrelated-api.cjs';

const namespaceMock = rs.mock();
const defaultMock = rstest.mock();
const defaultHoisted = rstest.hoisted(() => ({ value: 'default' })).value;

function shadowed() {
  const rs = { mock: () => 'shadowed', hoisted: (fn) => fn() };
  return [rs.mock(), rs.hoisted(() => 'shadowed-hoisted')];
}

it('does not error on unrelated ESM or shadowed bindings', () => {
  expect(namespaceMock).toBe('local mock');
  expect(defaultMock).toBe('local mock');
  expect(defaultHoisted).toBe('default');
  expect(shadowed()).toEqual(['shadowed', 'shadowed-hoisted']);
});
