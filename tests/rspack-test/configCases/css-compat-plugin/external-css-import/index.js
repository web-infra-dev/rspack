import './normal.css';
import './with-import.css';

it('should order external @import before local css and load @import-only async chunk', async () => {
  const mod = await import(/* webpackChunkName: "ext-only" */ './chunk-ext-only');
  expect(mod.ok).toBe(true);
  const sheets = Object.values(window.__LINK_SHEET__ || {}).join('\n');
  expect(sheets).toContain('ext-async.css');
});
