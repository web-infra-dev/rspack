// Activate through the hot harness's lazy compilation server without installing
// the proxy chunk in the browser. Its id may be reused by the worker (#16875).
export default {
  checkSteps: false,
  snapshotContent(content) {
    return content
      .replace(/[ \t]+$/gm, '')
      .replace(
        /\/\/ webpack\/runtime\/jsonp_chunk_loading[\s\S]*$/,
        '// webpack/runtime/jsonp_chunk_loading\n/* runtime omitted */',
      );
  },
  moduleScope(scope, _stats, { lazyCompilation }) {
    scope.activate = async (identifier) => {
      const url = new URL('/_rspack/lazy/trigger', lazyCompilation.serverUrl);
      const response = await fetch(url, { method: 'POST', body: identifier });
      expect(response.status).toBe(200);
      await response.text();
    };
  },
};
