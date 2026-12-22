const { rs } = require('@rstest/core');

const cjsExprMock = rs.mock('./foo', () => ({ value: 'cjs' }));

// Local shadowed binding must not trigger an error.
function shadowed() {
  const rs = {
    mock: () => 'shadowed-mock',
    hoisted: (fn) => fn(),
  };
  return [rs.mock('./foo'), rs.hoisted(() => 1)];
}

module.exports = { cjsExprMock, shadowed };
