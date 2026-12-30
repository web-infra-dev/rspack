import * as path from 'path';
import { sep } from 'path/win32';

const getNamespace = () => path;

it('should not redeclare the binding when one external has no export path', () => {
	expect(getNamespace().posix.sep).toBe('/');
	expect(sep).toBe('\\');
});
