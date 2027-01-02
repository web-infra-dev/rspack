const button = document.createElement('button');
button.textContent = 'Open view';
document.body.appendChild(button);

button.onclick = async () => {
  const { render } = await import('./view.js');
  render(document.body);
  await import('./vendor/lib.js');
  button.dataset.done = 'true';
};
