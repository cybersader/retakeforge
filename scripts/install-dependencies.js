#!/usr/bin/env node

import { execFileSync } from 'node:child_process';

function commandAvailable(command) {
  try {
    execFileSync(command, ['--version'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

const command = commandAvailable('bun') ? 'bun' : 'npm';
console.log(`Installing dependencies with ${command}...`);
execFileSync(command, ['install'], { stdio: 'inherit' });
