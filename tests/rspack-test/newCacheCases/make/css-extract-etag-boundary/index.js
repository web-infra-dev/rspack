import './style.css';

it('should not collide CssModule etag across content and sourceMap boundaries', async () => {
  if (COMPILER_INDEX < 2) await NEXT_START();
});
