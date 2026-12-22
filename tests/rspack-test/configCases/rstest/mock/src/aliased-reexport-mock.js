import { helper as rs } from '../reexport-rstest';
import { value as fooValue } from './foo';

rs.mock('./foo', () => ({ value: 'aliased-reexport-mock' }));
const hoistedValue = rs.hoisted(() => 'aliased-reexport-hoisted');

export { fooValue, hoistedValue };
