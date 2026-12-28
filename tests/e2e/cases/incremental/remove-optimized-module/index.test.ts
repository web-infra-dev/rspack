import path from 'node:path';
import { test, expect } from '@/fixtures';

test('remove optimized module should not panic', async ({
  page,
  fileAction,
  rspack,
}) => {
  await expect(page.locator('#main')).toHaveText('Button');

  // Watchpack cannot report a removal until its initial scan has seen the file.
  const button = path.join(rspack.projectDir, 'comp/Button.js');
  await expect
    .poll(() => {
      const entry = rspack.compiler.watchFileSystem
        ?.getTimeInfoEntries?.()
        .get(button);
      return entry && entry !== 'ignore' ? entry.timestamp : undefined;
    })
    .toEqual(expect.any(Number));

  fileAction.deleteFile('comp/Button.js');

  const overlay = page.frameLocator('#rspack-dev-server-client-overlay');
  await expect(
    overlay.getByText("Module not found: Can't resolve './Button.js'"),
  ).toBeVisible();

  fileAction.updateFile(
    'comp/Button.js',
    () => "export const Button = 'NewButton';",
  );
  await expect(page.locator('#main')).toHaveText('NewButton');
});
