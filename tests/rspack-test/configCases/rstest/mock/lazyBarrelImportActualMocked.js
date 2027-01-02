import * as actual from './src/lazy-barrel' with { rstest: 'importActual' };
import { iconA } from './src/lazy-barrel';

rs.mock('./src/lazy-barrel', () => ({
	...actual,
	iconA: `mocked-${actual.iconB}`,
}));

it('should let the partial mock factory read iconB from importActual without expanding the barrel', () => {
	expect(iconA).toBe('mocked-real-iconB');
});
