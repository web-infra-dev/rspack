import rs from './unrelated-esm.js';
import { rs as rstest } from './unrelated-esm.js';

export const defaultMock = rs.mock();
export const defaultHoisted = rs.hoisted(() => ({ value: 'default-hoisted' })).value;
export const namedMock = rstest.mock();
export const namedHoisted = rstest.hoisted(() => ({ value: 'named-hoisted' })).value;
