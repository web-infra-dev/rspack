export default function () {
	return `export default {
		query: __resourceQuery,
		fragment: __resourceFragment,
		marker: ${JSON.stringify(this.getOptions().marker)}
	};`;
}
