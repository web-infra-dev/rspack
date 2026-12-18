import fs from 'node:fs';
import nodeProcess from 'node:process';
import binding from '@rspack/binding';
import { expect, it, rs } from 'rstack/test';
import { ThreadsafeOutputNodeFS } from '../../src/FileSystem';
import { getOutputFileSystemForBinding } from '../../src/node/NodeEnvironmentPlugin';

it('defaults to native output where supported', () => {
  const output = getOutputFileSystemForBinding(undefined);
  if ('__napiBindingTarget' in binding || nodeProcess.permission) {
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

it('keeps the output policy when a plugin replaces the global process', () => {
  const replacement = Object.create(nodeProcess, {
    getBuiltinModule: { value: undefined },
    permission: { value: nodeProcess.permission ? undefined : {} },
  });
  const before = getOutputFileSystemForBinding(undefined);
  rs.stubGlobal('process', replacement);
  try {
    const after = getOutputFileSystemForBinding(undefined);
    if (before === binding.OutputFileSystemKind.Native) {
      expect(after).toBe(before);
    } else {
      expect(after).toBeInstanceOf(ThreadsafeOutputNodeFS);
    }
  } finally {
    rs.unstubAllGlobals();
  }
});
