import { join } from 'path';
import posix from 'path/posix';
import { sep } from 'path/win32';

it('should not redeclare the binding for default and named imports', () => {
	expect(typeof join).toBe('function');
	expect(posix.sep).toBe('/');
	expect(sep).toBe('\\');
});
