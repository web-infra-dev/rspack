function onFinally() {
	globalThis.__finallyExportCalled = (globalThis.__finallyExportCalled || 0) + 1;
}

export { onFinally as finally };
