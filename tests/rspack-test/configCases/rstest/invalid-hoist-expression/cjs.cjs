const { rs } = require('@rstest/core');

const cjsExprMock = rs.mock('./foo', () => ({ value: 'cjs' }));

module.exports = { cjsExprMock };
