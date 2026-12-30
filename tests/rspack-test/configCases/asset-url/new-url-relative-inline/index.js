const icon = new URL('./a.svg?inline', import.meta.url)

it('should inline an `asset/inline` target of `new URL()`', () => {
	expect(icon.href).toBe(
		'data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=',
	)
})
