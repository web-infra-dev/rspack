export default options => options.flatMap(() => [
	/JavaScript parse error: Cannot assign to import 'a'/,
	/JavaScript parse error: Cannot assign to import 'alias'/,
	/JavaScript parse error: Cannot assign to import 'value'/,
	/JavaScript parse error: Cannot assign to import 'ns'/,
	/JavaScript parse error: Cannot assign to import 'nested'/,
	/JavaScript parse error: Cannot assign to import 'target'/
]);
