import { expect, test } from '@/fixtures';

test('preserves extracted CSS when lazy compilation moves it to another chunk', async ({
  page,
  fileAction,
}) => {
  const button = page.getByRole('button', { name: 'Open view' });
  await button.click();

  // Both lazy compilation updates must finish before checking the stylesheet.
  await expect(button).toHaveAttribute('data-done', 'true');
  const view = page.locator('.view');
  await expect(view).toHaveText('Lazy view loaded');
  await expect(view).toHaveCSS('color', 'rgb(0, 128, 0)');

  fileAction.updateFile('src/vendor/lib.css', (content) =>
    content.replace('rgb(0, 128, 0)', 'rgb(255, 0, 0)'),
  );
  await expect(view).toHaveCSS('color', 'rgb(255, 0, 0)');
  await expect(button).toHaveAttribute('data-done', 'true');
});
