#!/usr/bin/env node

import { execFileSync } from 'node:child_process';

function execTool(command, args, options) {
  const isWindowsCmd = process.platform === 'win32' && command === 'npm';
  const file = isWindowsCmd ? (process.env.ComSpec || 'cmd.exe') : command;
  const fileArgs = isWindowsCmd ? ['/d', '/s', '/c', command, ...args] : args;
  return execFileSync(file, fileArgs, options);
}

function commandAvailable(command) {
  try {
    execTool(command, ['--version'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

const command = commandAvailable('bun') ? 'bun' : 'npm';
console.log(`Installing dependencies with ${command}...`);
execTool(command, ['install'], { stdio: 'inherit' });
