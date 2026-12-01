# Paired Module Federation layer runtime

These six unmodified package archives pin the runtime used by the native layer
integration tests. They were published by
[Module Federation core PR #5322](https://github.com/module-federation/core/pull/5322)
at commit `56b2eac4f446dd1ae8dca5948f427f2d50e53b5e`. This preview implements the
`declaredShareScopes` protocol emitted by this Rspack change.

`provenance.json` records each package's published URL, version, byte count, and
SHA-512 integrity. The archives form the complete six-package runtime dependency
graph. Their contents have not been rewritten or repacked.

Only the `@module-federation/runtime-tools-layers` test alias selects this preview.
The ordinary `@module-federation/runtime-tools` catalog dependency stays at
`2.9.4`, including the existing compatibility controls.

## Why the archives are checked in

The preview publisher writes URLs for dependencies between its packages. pnpm
12.23 rejects those transitive URLs with its default `blockExoticSubdeps` policy.
The workspace keeps that protection enabled and declares the ten preview
dependency edges as explicit local-file overrides instead. These overrides
select only the named runtime parents at version `2.9.5`; they do not change the
ordinary `2.9.4` runtime family or unrelated registry packages.

Checked-in archives make the test installation reproducible without a download
hook or a dependency on preview-server availability. pnpm also checks their
integrities from `pnpm-lock.yaml` during installation.

## Verify or refresh

From the repository root, verify the recorded archive bytes with Node.js:

```sh
node --input-type=module <<'NODE'
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
const directory = 'tests/rspack-test/fixtures/module-federation-runtime-56b2eac';
const { artifacts } = JSON.parse(readFileSync(`${directory}/provenance.json`, 'utf8'));
for (const artifact of artifacts) {
  const bytes = readFileSync(`${directory}/${artifact.file}`);
  assert.equal(bytes.length, artifact.bytes, artifact.file);
  assert.equal(
    `sha512-${createHash('sha512').update(bytes).digest('base64')}`,
    artifact.integrity,
    artifact.file,
  );
}
console.log(`Verified ${artifacts.length} preview archives.`);
NODE
```

To refresh, download a single published Core commit's complete runtime family,
check every package name and internal dependency against that commit, update the
provenance and local overrides, and regenerate the lockfile with the repository's
pinned pnpm version. Run a frozen install and the layer integration tests.

Remove this directory and its ten workspace overrides when a published runtime
release supports `declaredShareScopes`. Update the test alias to that release and
regenerate the lockfile together; do not retain these temporary overrides when
upgrading the ordinary runtime catalog to `2.9.5`.
