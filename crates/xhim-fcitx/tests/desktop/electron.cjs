// Run with a locally installed Electron. No npm install or network is needed.
const { app, BrowserWindow } = require('electron');
let window;
app.whenReady().then(() => {
  console.log(JSON.stringify({ event: 'environment', versions: process.versions,
    argv: process.argv, session: process.env.XDG_SESSION_TYPE }));
  window = new BrowserWindow({ width: 860, height: 720, webPreferences: {
    nodeIntegration: false, contextIsolation: true, sandbox: true,
  } });
  window.webContents.on('console-message', (_event, ...args) => {
    // Electron has shipped both positional and details-object forms.
    console.log(...args);
  });
  window.loadFile(require('node:path').join(__dirname, 'editor.html'));
});
app.on('window-all-closed', () => app.quit());
