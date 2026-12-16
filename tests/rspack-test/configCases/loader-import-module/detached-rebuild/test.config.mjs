/** @type {import('@rspack/test-tools').TConfigCaseConfig} */
export default {
  checkCache({ namespace, cold, restored }) {
    if (namespace === '|Compilation/modules') {
      // detached-import-loader marks target.js?0..19 non-cacheable and finishMake
      // forces two rebuilds per target, so only index.js is reused from cache.
      expect(cold).toEqual({ hits: 0, misses: 61, reused: 0, stores: 21 });
      expect(restored).toEqual({ hits: 61, misses: 0, reused: 1, stores: 20 });
      return true;
    }
  },
};
