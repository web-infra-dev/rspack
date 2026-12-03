import { require } from './unrelated-api.cjs';
const { rs } = require('@rstest/core');
export const result = rs.requireActual('./foo');
