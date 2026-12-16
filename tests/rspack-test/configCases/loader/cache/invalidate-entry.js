import modeValue from './mode.js';
import aliasValue from './alias.custom';
import filteredHit from './filtered-hit.css';
import filteredMiss from './filtered-miss.css';

it('should invalidate loader cache on cache.version or alias query changes while reusing cross-rule CSS cache', () => {
  expect(modeValue).toBe('production');
  expect(aliasValue).toBe('from-alias-v2');
  expect(filteredHit.toString()).toContain('crimson');
  expect(filteredMiss.toString()).toContain('COLOR_SKIP');
});
