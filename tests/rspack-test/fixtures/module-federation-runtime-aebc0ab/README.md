# Paired Module Federation layer runtime

These six unmodified package archives pin the runtime used by the native layer
integration tests. They were published by
[Module Federation core PR #5322](https://github.com/module-federation/core/pull/5322)
at commit `aebc0abc4b6278153f8d8728ae23d548f04549c5`. This preview implements the
`declaredShareScopes` protocol emitted by this Rspack change, advertises
`bundlerRuntime.supportsDeclaredShareScopes`, and retains the narrow legacy
reader required by the already published Enhanced 2.9.5 compiler output.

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
const directory = 'tests/rspack-test/fixtures/module-federation-runtime-aebc0ab';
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

## Stable release adoption

Before releasing the native layer feature, adopt an aligned stable runtime
family that advertises `bundlerRuntime.supportsDeclaredShareScopes === true`
and supports both the new record and the published Enhanced compiler's legacy
fields. Advance the ordinary catalog and layer test alias to that actual release
and run the native/Core cross-compiler tests together. The preview-only alias is
not the runtime supplied to ordinary users.

The core package's optional runtime-tools peer range remains broad for ordinary
unlayered builds. Layered builds check the declared-scope capability at runtime;
no guessed minimum version replaces that check.

Remove this directory and its ten workspace overrides when adopting that stable
family, and regenerate the lockfile together. The overrides match exact parent
version `2.9.5`, so they must not remain when the ordinary catalog adopts that
version either. Released 2.9.5 alone does not advertise the new capability.
