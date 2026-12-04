export default function () {
	return `export default ${JSON.stringify({
		greeting: this.getOptions().greeting,
		query: this.resourceQuery,
		fragment: this.resourceFragment
	})};`;
}
