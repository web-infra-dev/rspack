import { rs } from '@rstest/core';

export const mocked = await rs.importMock('./src/foo');
const { value: destructured = require('./src/baz').value } = rs.requireMock('./src/foo');
const { missing = require('./src/baz').value } = rs.requireMock('./src/foo');

export { destructured, missing };
