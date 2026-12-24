const icon = new URL('./a.svg', import.meta.url);

it('should update new URL() when an emit:false asset crosses dataUrlCondition.maxSize', () => {
	if (WATCH_STEP === '1') {
		expect(icon.href).toBe(
			'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=',
		);
	} else {
		expect(icon.href).toMatch(/\/assets\/a\.svg$/);
	}
});
