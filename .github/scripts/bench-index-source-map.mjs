import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  appendFileSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const [fixtureArg, mode] = process.argv.slice(2);
const configPath = resolve(fixtureArg);

async function build() {
  process.env.NODE_ENV = 'production';
  const { rspack } = await import('../../packages/rspack/dist/index.js');
  const { default: fixture } = await import(configPath);
  const outputPath = mkdtempSync(join(tmpdir(), 'rspack-index-map-ci-'));
  const start = performance.now();
  const compiler = rspack({
    ...fixture,
    context: dirname(configPath),
    mode: 'production',
    cache: false,
    devtool: false,
    optimization: {
      ...fixture.optimization,
      concatenateModules: false,
      minimize: false,
    },
    output: { ...fixture.output, path: outputPath },
    plugins: [
      ...(fixture.plugins ?? []),
      new rspack.SourceMapDevToolPlugin({
        filename: '[file].map',
        test: /\.((c|m)?js|css)($|\?)/i,
        ...(mode === 'regular' && { indexMap: false }),
      }),
    ],
  });
  try {
    const stats = await new Promise((resolve, reject) => {
      compiler.run((error, stats) => (error ? reject(error) : resolve(stats)));
    });
    const buildMs = performance.now() - start;
    assert(!stats.hasErrors(), stats.toString('errors-only'));
    const { entries } = stats.toJson({ all: false, logging: 'verbose' })
      .logging['rspack.SourceMapDevToolPlugin'];
    const collect = entries.find(
      (entry) =>
        entry.type === 'time' &&
        entry.message.startsWith('collect source maps: '),
    );
    const collectMs = Number(collect.message.match(/: ([\d.]+) ms$/)[1]);
    let mapBytes = 0;
    let sections = 0;
    for (const file of readdirSync(outputPath, { recursive: true })) {
      if (!/\.(c|m)?js\.map$/.test(file)) continue;
      const json = readFileSync(join(outputPath, file));
      mapBytes += json.length;
      sections += JSON.parse(json).sections?.length ?? 0;
    }
    assert(mapBytes > 0);
    assert.equal(sections > 0, mode === 'index');
    console.log(JSON.stringify({ buildMs, collectMs, mapBytes, sections }));
  } finally {
    try {
      await new Promise((resolve, reject) => {
        compiler.close((error) => (error ? reject(error) : resolve()));
      });
    } finally {
      rmSync(outputPath, { recursive: true, force: true });
    }
  }
}

function runBuild(mode) {
  const result = spawnSync(
    process.execPath,
    [fileURLToPath(import.meta.url), configPath, mode],
    { encoding: 'utf8' },
  );
  assert.equal(result.status, 0, result.stderr || result.error?.message);
  return JSON.parse(result.stdout.trim().split('\n').at(-1));
}

function median(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2;
}

if (mode) {
  await build();
} else {
  runBuild('regular');
  runBuild('index');
  const pairs = [];
  for (let i = 0; i < 10; i++) {
    const order = i % 2 ? ['index', 'regular'] : ['regular', 'index'];
    const row = Object.fromEntries(order.map((mode) => [mode, runBuild(mode)]));
    pairs.push(row);
    console.log('Index map benchmark pair', JSON.stringify(row));
  }

  const rows = [
    '### Index source map A/B',
    '',
    'Ecosystem 10000 fixture, 10 interleaved pairs, no minification, module concatenation or cache.',
    '',
    '| Metric | Regular | Index | Paired difference |',
    '| --- | ---: | ---: | ---: |',
  ];
  for (const [key, label] of [
    ['collectMs', 'Collect source maps (ms)'],
    ['buildMs', 'Build (ms)'],
    ['mapBytes', 'JS maps (bytes)'],
    ['sections', 'Sections'],
  ]) {
    const regular = median(pairs.map((pair) => pair.regular[key]));
    const index = median(pairs.map((pair) => pair.index[key]));
    const delta = median(
      pairs.map((pair) => pair.index[key] - pair.regular[key]),
    );
    rows.push(
      `| ${label} | ${regular.toFixed(2)} | ${index.toFixed(2)} | ${delta.toFixed(2)} |`,
    );
  }
  const summary = rows.join('\n');
  console.log(summary);
  if (process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, summary + '\n');
  }
}
