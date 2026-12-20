it('should expose the JSON value as the default export', async () => {
	const jsonModule = await import(/*webpackIgnore: true*/'./json.mjs');
	expect(jsonModule.default).toEqual({ foo: 'bar' });
})
