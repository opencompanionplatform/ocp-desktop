'use strict';

const childProcess = require('node:child_process');
const { existsSync } = require('node:fs');
const path = require('node:path');

const nodeDirectory = path.dirname(process.execPath);
const npmCli = path.join(nodeDirectory, 'node_modules', 'npm', 'bin', 'npm-cli.js');

if (process.platform === 'win32' && /[\\/]electron-builder[\\/]cli\.js$/i.test(process.argv[1] ?? '') && existsSync(npmCli)) {
    const npmArgs = [
        'list', '-a', '--include', 'prod', '--include', 'optional',
        '--omit', 'dev', '--json', '--long', '--silent', '--loglevel=error',
    ];
    const quote = value => "'" + value.replaceAll("'", "''") + "'";
    const expectedCommands = ['npm.cmd', path.join(nodeDirectory, 'npm.cmd')].map(command => {
        const invocation = [command, ...npmArgs].map(quote).join(' ');
        return ("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); & " +
            invocation + "; exit $LASTEXITCODE").toLowerCase();
    });

    // electron-builder wraps this read-only npm query in Windows PowerShell.
    // Use the same Node distribution's npm and keep the collector's spawn options.
    const spawn = childProcess.spawn;
    childProcess.spawn = function (file, args, options) {
        if (file === 'powershell.exe' && Array.isArray(args) && args.length === 4 &&
            args[0] === '-NoProfile' && args[1] === '-NonInteractive' &&
            args[2] === '-EncodedCommand' && typeof args[3] === 'string') {
            const command = Buffer.from(args[3], 'base64').toString('utf16le').toLowerCase();
            if (expectedCommands.includes(command)) {
                console.log('[OCP Release] Electron dependency collector using bundled npm CLI directly.');
                return spawn.call(this, process.execPath, [npmCli, ...npmArgs], options);
            }
        }
        return Reflect.apply(spawn, this, arguments);
    };
}
