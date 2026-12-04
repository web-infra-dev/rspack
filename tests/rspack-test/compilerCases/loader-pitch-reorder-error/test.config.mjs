import assert from 'node:assert/strict';
import path from 'node:path';
import { rspack } from '@rspack/core';
import {
	closeCompiler,
	runCompiler,
} from '@rspack/test-tools/helper/lifecycle';
import { createFsFromVolume, Volume } from 'memfs';

/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
	description:
		'preserves dependencies and pitch lookup when a pitch loader reorders loaders or throws',
	async run() {
		let currentEntry = './first.js';
		const contextDir = import.meta.dirname;
		const watchedFile = path.join(contextDir, 'watched.txt');
		const fs = createFsFromVolume(new Volume());
		const compiler = rspack({
			mode: 'development',
			devtool: false,
			cache: false,
			context: contextDir,
			entry: () => currentEntry,
			output: {
				path: '/dist',
				filename: 'main.js',
			},
			module: {
				rules: [
					{
						test: /(first|reorder-ok)\.js$/,
						use: ['./loader-a.mjs', './loader-b.mjs'],
					},
					{
						test: /second\.js$/,
						use: ['./loader-b.mjs'],
					},
				],
			},
		});
		compiler.outputFileSystem = fs;

		try {
			currentEntry = './first.js';
			const firstStats = await runCompiler(compiler);
			assert.equal(firstStats.hasErrors(), true);
			const firstErrors = firstStats.toJson({ errors: true }).errors ?? [];
			assert(
				firstErrors.some((error) =>
					error.message.includes('pitch failure from B'),
				),
			);
			assert.equal(firstStats.compilation.fileDependencies.has(watchedFile), true);

			currentEntry = './second.js';
			const secondStats = await runCompiler(compiler);
			assert.equal(secondStats.hasErrors(), false);
			assert.match(fs.readFileSync('/dist/main.js', 'utf-8'), /pitched-by-B/);

			currentEntry = './reorder-ok.js';
			const reorderStats = await runCompiler(compiler);
			assert.equal(reorderStats.hasErrors(), false);
			assert.match(
				fs.readFileSync('/dist/main.js', 'utf-8'),
				/reordered-ok/,
			);

			currentEntry = './second.js';
			const finalStats = await runCompiler(compiler);
			assert.equal(finalStats.hasErrors(), false);
			assert.match(fs.readFileSync('/dist/main.js', 'utf-8'), /pitched-by-B/);
		} finally {
			await closeCompiler(compiler);
		}
	},
};
