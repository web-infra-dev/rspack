import fs from 'node:fs';
import nodeProcess from 'node:process';
import binding from '@rspack/binding';
import { expect, it } from 'rstack/test';
import { ThreadsafeOutputNodeFS } from '../../src/FileSystem';
import { getOutputFileSystemForBinding } from '../../src/node/NodeEnvironmentPlugin';

it('defaults to native output where supported', () => {
  const output = getOutputFileSystemForBinding(undefined);
  if (binding.nativeOutputFileSystem === undefined || nodeProcess.permission) {
    expect(output).toBeInstanceOf(ThreadsafeOutputNodeFS);
  } else {
    expect(output).toBe(binding.OutputFileSystemKind.Native);
  }
});

it('uses JavaScript callbacks for an explicit node:fs assignment', () => {
  expect(getOutputFileSystemForBinding(fs)).toBeInstanceOf(
    ThreadsafeOutputNodeFS,
  );
});

it('disables output only for null', () => {
  expect(getOutputFileSystemForBinding(null)).toBe(
    binding.OutputFileSystemKind.Noop,
  );
});
