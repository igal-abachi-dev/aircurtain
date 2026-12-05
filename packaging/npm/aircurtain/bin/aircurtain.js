#!/usr/bin/env node
// The npm entry point for `aircurtain` and `ac` (E13-EN02-T04): finds the native binary
// in the platform package npm installed (an optional dependency selected by its `os` and
// `cpu` fields), runs it with this process's stdio, and exits with its exit code.
//
// stdin and stdout are inherited, never piped, so MCP frames pass through byte for byte
// (`npx aircurtain wrap -- <server>` works as a host's stdio server). No postinstall
// script: nothing runs at install time.
'use strict';

const { spawnSync } = require('node:child_process');
const path = require('node:path');

const PLATFORMS = {
  'win32-x64': '@aircurtain/cli-win32-x64',
  'win32-arm64': '@aircurtain/cli-win32-arm64',
  'linux-x64': '@aircurtain/cli-linux-x64',
  'linux-arm64': '@aircurtain/cli-linux-arm64',
  'darwin-x64': '@aircurtain/cli-darwin-x64',
  'darwin-arm64': '@aircurtain/cli-darwin-arm64',
};

function binaryPath() {
  const key = `${process.platform}-${process.arch}`;
  const pkg = PLATFORMS[key];
  if (!pkg) {
    throw new Error(`aircurtain has no build for ${key}; see https://github.com/igal-abachi-dev/aircurtain#get-started`);
  }
  const exe = process.platform === 'win32' ? 'aircurtain.exe' : 'aircurtain';
  try {
    return path.join(path.dirname(require.resolve(`${pkg}/package.json`)), 'bin', exe);
  } catch {
    throw new Error(
      `the platform package ${pkg} is not installed. Reinstall without --omit=optional ` +
        `(or --no-optional), or install aircurtain with winget, scoop or cargo.`,
    );
  }
}

function main() {
  let exe;
  try {
    exe = binaryPath();
  } catch (error) {
    process.stderr.write(`aircurtain: ${error.message}\n`);
    return 1;
  }
  // `aircurtain` and `ac` are the same command, so both bins run the same binary.
  const result = spawnSync(exe, process.argv.slice(2), {
    stdio: 'inherit',
    windowsHide: true,
  });
  if (result.error) {
    process.stderr.write(`aircurtain: cannot run ${exe}: ${result.error.message}\n`);
    return 1;
  }
  if (result.signal) {
    // Re-raise the signal so the caller sees the same termination.
    process.kill(process.pid, result.signal);
    return 1;
  }
  return result.status ?? 1;
}

process.exitCode = main();
