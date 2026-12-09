export const componentCount = 150;

export const files = {
  './src/main.ts': `
	const components = require.context('./components', false, /\\.js$/);
	const rspack: string = "rspack";
	console.log(rspack, components.keys());`,
  ...Object.fromEntries(
    Array.from({ length: componentCount }, (_, index) => [
      `./src/components/component-${index}.js`,
      `export default "wasi-component-${index}";`,
    ]),
  ),
};

export const config = {
  mode: 'development',
  devtool: false,
  entry: './src/main.ts',
  module: {
    rules: [
      {
        test: /\.ts$/,
        use: {
          loader: 'builtin:swc-loader',
          options: {
            detectSyntax: 'auto',
          },
        },
        type: 'javascript/auto',
      },
    ],
  },
};
