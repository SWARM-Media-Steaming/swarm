'use strict';

// The hosted service stores its data in Postgres. Each test gets its own
// throwaway local container, removed when the test ends.
const { execFileSync } = require('node:child_process');
const { setTimeout: delay } = require('node:timers/promises');

const docker = (...args) => execFileSync('docker', args, {
  encoding: 'utf8', timeout: 300000, stdio: ['ignore', 'pipe', 'pipe'],
}).trim();

async function startPostgres(t) {
  const id = docker('run', '-d', '--rm', '-e', 'POSTGRES_PASSWORD=postgres',
    '-p', '127.0.0.1::5432', 'postgres:16-alpine');
  t.after(() => docker('rm', '-f', id));
  const deadline = Date.now() + 60000;
  for (;;) {
    try {
      // Over TCP: the image's temporary bootstrap server only has a socket.
      docker('exec', id, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres');
      break;
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await delay(100);
    }
  }
  const port = docker('port', id, '5432/tcp').split('\n')[0].split(':').at(-1);
  return {
    url: `postgres://postgres:postgres@127.0.0.1:${port}/postgres`,
    // psql prints the command tag, for example "INSERT 0 1".
    sql: statement => docker('exec', id, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1',
      '-c', statement),
  };
}

module.exports = { startPostgres };
