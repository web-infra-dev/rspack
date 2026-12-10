export default function () {
	return `export default ${JSON.stringify({
		greeting: this.getOptions().greeting,
		ident: this.loaders[this.loaderIndex].ident,
		query: this.resourceQuery,
		fragment: this.resourceFragment
	})};`;
}
