'use strict';

const childProcess = require('node:child_process');
const { syncBuiltinESMExports } = require('node:module');

// Vite 6 and 7 run "net use" to normalize paths from mapped shares.
// The local-only ARM64 build already uses a system drive view. An empty
// listing lets Vite use native realpath without contacting the network.
if (process.platform === 'win32' && /[\\/]vite[\\/]bin[\\/]vite\.js$/i.test(process.argv[1] ?? '')) {
  childProcess.exec = new Proxy(childProcess.exec, {
    apply(exec, receiver, args) {
      if (args.length === 2 && args[0] === 'net use' && typeof args[1] === 'function') {
        console.log('[OCP Release] Vite is using local paths (skipped net use).');
        return Reflect.apply(exec, receiver, ['exit /b 0', args[1]]);
      }
      return Reflect.apply(exec, receiver, args);
    },
  });
  syncBuiltinESMExports();
}
