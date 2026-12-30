import * as posix from 'path/posix';
import { sep } from './commonjs.cjs';

const getNamespace = () => posix;

it('should not redeclare the binding for ES and CommonJS modules', () => {
	expect(getNamespace().sep).toBe('/');
	expect(sep).toBe('\\');
});
