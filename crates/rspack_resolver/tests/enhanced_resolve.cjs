const fs = require('node:fs');
const path = require('node:path');
const { ResolverFactory } = require('enhanced-resolve');

const root = process.argv[2];
const app = path.join(root, 'app');
const lib = path.join(root, 'packages', 'lib');
fs.mkdirSync(app);
fs.mkdirSync(lib, { recursive: true });
fs.symlinkSync(lib, path.join(app, 'link'), 'junction');
fs.writeFileSync(path.join(app, 'file.js'), 'app');
fs.writeFileSync(path.join(root, 'packages', 'file.js'), 'packages');
fs.writeFileSync(path.join(lib, 'index.js'), '');

const requests = [
  app + '/file.js',
  app + '/link/../file.js',
  app + '/missing/../file.js',
  app + '/.//file.js',
  app + '/link/index.js',
];
if (process.platform === 'win32') {
  requests.push(app + '\\file.js', app + '\\link\\..\\file.js');
}

const resolutions = [];
for (const symlinks of [true, false]) {
  const resolver = ResolverFactory.createResolver({
    fileSystem: fs,
    useSyncFileSystemCalls: true,
    symlinks,
  });
  for (const request of requests) {
    resolutions.push([symlinks, request, resolver.resolveSync({}, app, request)]);
  }
}

// Compare the join step without accessing a network share or device.
const joins = [];
if (process.platform === 'win32') {
  const resolver = ResolverFactory.createResolver({ fileSystem: fs });
  for (const request of [
    'C:',
    'C:\\..\\file.js',
    '\\\\server\\share\\dir\\..\\file.js',
    '\\\\?\\C:\\dir\\..\\file.js',
    '\\\\?\\UNC\\server\\share\\dir\\..\\file.js',
  ]) {
    joins.push([request, resolver.join(app, request)]);
  }
  const relative = 'C:..\\file.js';
  console.error('enhanced-resolve', relative, { module: resolver.isModule(relative) });
}

process.stdout.write(JSON.stringify({ resolutions, joins }));
