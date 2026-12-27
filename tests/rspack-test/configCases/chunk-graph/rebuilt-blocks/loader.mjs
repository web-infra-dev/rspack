export default function (source) {
	const first = this.getOptions().isRebuild()
		? 'import(/* webpackChunkName: "new" */ "./new"),'
		: "";
	return `${source}
		async function load() {
			const modules = await Promise.all([
				${first}
				import(/* webpackChunkName: "old" */ "./old"),
				import(/* webpackChunkName: "again" */ "./old")
			]);
			return modules.map(m => m.default);
		}`;
}
