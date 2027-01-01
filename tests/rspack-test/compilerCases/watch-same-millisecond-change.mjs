import fs from 'node:fs';
import path from 'node:path';

const CASE_NAME = 'watch-same-millisecond-change';
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** @type {import("@rspack/test-tools").TCompilerCaseConfig} */
export default {
	description:
		'should build a change once when the clock has not moved since it was seen',
	options(context) {
		const source = path.join(context.getDist(CASE_NAME), 'src');
		const entry = path.join(source, 'index.js');
		fs.rmSync(context.getDist(CASE_NAME), { recursive: true, force: true });
		fs.mkdirSync(source, { recursive: true });
		fs.writeFileSync(entry, 'console.log(1);\n');
		// Keep the initial files out of the first watch's accuracy window.
		const past = new Date(Date.now() - 10_000);
		fs.utimesSync(entry, past, past);
		context.setValue('entry', entry);
		return {
			context: source,
			mode: 'development',
			devtool: false,
			target: 'node',
			entry: './index.js',
			output: { path: path.join(context.getDist(CASE_NAME), 'dist') },
		};
	},
	async build(context, compiler) {
		const now = Date.now;
		let builds = 0;
		let watching;
		const firstBuild = new Promise((resolve, reject) => {
			watching = compiler.watch({ aggregateTimeout: 0 }, (error, stats) => {
				if (error) return reject(error);
				if (stats.hasErrors()) return reject(new Error(stats.toString()));
				builds++;
				resolve();
			});
		});
		try {
			await firstBuild;
			await wait(300);

			// Stop the clock in the millisecond the change is seen, so a build
			// that does not wait for it to move starts in that millisecond.
			compiler.hooks.invalid.tap(CASE_NAME, (_file, changeTime) => {
				if (Date.now !== now) return;
				Date.now = () => changeTime;
				setTimeout(() => {
					Date.now = now;
				}, 100);
			});
			fs.writeFileSync(context.getValue('entry'), 'console.log(2);\n');
			await wait(1500);
			context.setValue('builds', builds);
		} finally {
			Date.now = now;
			await new Promise((resolve, reject) =>
				watching.close((error) => (error ? reject(error) : resolve())),
			);
		}
	},
	async check({ context }) {
		expect(context.getValue('builds')).toBe(2);
	},
};
