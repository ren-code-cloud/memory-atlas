#!/usr/bin/env node
/**
 * Loopback relay for local development.
 *
 * Ollama on Windows listens on 127.0.0.1 only, which WSL in NAT mode cannot
 * reach. This relay binds one host-only address (the WSL vEthernet gateway)
 * and forwards to the loopback Ollama port. It exposes nothing on the LAN and
 * changes no system configuration. Stop it when done.
 *
 * Usage: node tools/ollama-relay.mjs <host> [listenPort] [targetPort]
 */
import net from 'node:net';

const host = process.argv[2];
const listenPort = Number(process.argv[3] ?? 11435);
const targetPort = Number(process.argv[4] ?? 11434);

if (!host) {
  console.error('usage: node tools/ollama-relay.mjs <host> [listenPort] [targetPort]');
  process.exit(2);
}

const server = net.createServer((client) => {
  const upstream = net.connect(targetPort, '127.0.0.1');
  client.pipe(upstream).pipe(client);
  const close = () => {
    client.destroy();
    upstream.destroy();
  };
  client.on('error', close);
  upstream.on('error', close);
});

server.on('error', (error) => {
  console.error(`relay failed: ${error.code ?? error.message}`);
  process.exit(1);
});

server.listen(listenPort, host, () => {
  console.log(`relay listening on ${host}:${listenPort} -> 127.0.0.1:${targetPort}`);
});
