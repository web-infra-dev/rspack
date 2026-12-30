// The test runner ignores attributes, Node.js would reject them for a built-in module
import posix from 'path/posix' with { type: 'json' };
import { sep } from 'path/win32' with { type: 'json' };

it('should not redeclare the binding for imports with attributes', () => {
	expect(posix.sep).toBe('/');
	expect(sep).toBe('\\');
});
