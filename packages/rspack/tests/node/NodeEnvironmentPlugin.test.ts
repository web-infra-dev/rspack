import binding from '@rspack/binding';
import { expect, it } from 'rstack/test';
import { getOutputFileSystemForBinding } from '../../src/node/NodeEnvironmentPlugin';

it('uses the no-op marker instead of JavaScript callbacks for disabled output', () => {
  for (const fs of [null, undefined]) {
    expect(getOutputFileSystemForBinding(fs)).toBe(
      binding.OutputFileSystemKind.Noop,
    );
  }
});
