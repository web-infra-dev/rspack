it('should preserve DOM link and cascade order when PageB loads shared CSS before PageA', async () => {
  // Load PageB FIRST so the shared library.css <link> is already attached in document.head.
  const b = await import(/* webpackChunkName: "pageB" */ './page-local-b.js');
  expect(b.pageB).toBe('pageB');

  // Load PageA SECOND; anchored insertBefore must place tailwind.css BEFORE the existing library.css
  // and theme.css + app.css AFTER library.css.
  const a = await import(/* webpackChunkName: "pageA" */ './page-local-a.js');
  expect(a.pageA).toBe('pageA');

  const links = Array.from(
    document.head.querySelectorAll('link[rel="stylesheet"]'),
  );
  const domMarkers = links.flatMap((link) => {
    const css = link.sheet && link.sheet.css ? link.sheet.css : '';
    return Array.from(css.matchAll(/\.marker-(\w+)/g), (m) => m[1]);
  });

  const pageAMarkers = domMarkers.filter((m) => m !== 'other');
  expect(pageAMarkers).toEqual(['tailwind', 'library', 'theme', 'app']);

  // Verify actual CSS cascade via getComputedStyle in JSDOM.
  const twLib = document.createElement('div');
  twLib.className = 'cascade-tw-lib';
  const libTheme = document.createElement('div');
  libTheme.className = 'cascade-lib-theme';
  const themeApp = document.createElement('div');
  themeApp.className = 'cascade-theme-app';
  document.body.appendChild(twLib);
  document.body.appendChild(libTheme);
  document.body.appendChild(themeApp);

  expect(window.getComputedStyle(twLib).color).toBe('rgb(0, 128, 0)');
  expect(window.getComputedStyle(libTheme).color).toBe('rgb(0, 0, 255)');
  expect(window.getComputedStyle(themeApp).color).toBe('rgb(128, 0, 128)');
});
