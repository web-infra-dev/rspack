// The installed page chunk loses its only module but keeps its id.
// It must receive an incremental update. See #16875.
it('updates an installed async chunk when its only module is replaced', async () => {
  const requests = [];
  const appendChild = document.head.appendChild;
  document.head.appendChild = function (element) {
    requests.push(element.src);
    return appendChild.call(this, element);
  };
  try {
    expect((await require('./load')()).default).toBe('A');
    expect(requests.some((url) => url.endsWith('/page.js'))).toBe(true);
  } finally {
    document.head.appendChild = appendChild;
  }

  await NEXT_HMR();
  expect(module.hot.status()).toBe('idle');
  expect((await require('./load')()).default).toBe('B');
});
