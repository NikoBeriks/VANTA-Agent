import { lookup } from "node:dns/promises";
import { BlockList, connect } from "node:net";

const ipv4Denied = new BlockList();
for (const [prefix, bits] of [
  ["0.0.0.0", 8], ["10.0.0.0", 8], ["100.64.0.0", 10], ["127.0.0.0", 8],
  ["169.254.0.0", 16], ["172.16.0.0", 12], ["192.0.0.0", 24], ["192.0.2.0", 24],
  ["192.88.99.0", 24], ["192.168.0.0", 16], ["198.18.0.0", 15], ["198.51.100.0", 24],
  ["203.0.113.0", 24], ["224.0.0.0", 3],
]) {
  ipv4Denied.addSubnet(prefix, bits);
}

export function publicHostname(origin) {
  try {
    const url = new URL(origin);
    if (url.origin !== origin || url.protocol !== "https:" || url.port ||
        !/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{1,62}$/.test(url.hostname) ||
        /\.(?:localhost|local|internal|onion|test|invalid|example|home|lan|arpa)$/.test(url.hostname)) return null;
    return url.hostname;
  } catch {
    return null;
  }
}

async function systemIpv4(hostname) {
  const entries = await lookup(hostname, { all: true, family: 4 });
  return entries.map(({ address }) => address);
}

export async function resolvePublicAddress(hostname, resolver = systemIpv4) {
  const addresses = await resolver(hostname);
  if (!addresses.length || addresses.some((address) => ipv4Denied.check(address, "ipv4"))) {
    throw new Error("Non-public DNS result");
  }
  return addresses[0];
}

export function allowPublicTunnels(server, { hostname, address, blocked, limit, timeout }) {
  const tunnels = new Set();
  let count = 0;
  server.on("connect", (request, downstream, initial) => {
    if (request.url !== hostname + ":443" || ++count > limit) {
      blocked.http += 1;
      downstream.end("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n");
      return;
    }
    // Chromium still verifies the remote certificate against the original hostname.
    // Connecting by address keeps every new tunnel on the validated DNS result.
    const upstream = connect({ host: address, port: 443, family: 4 });
    const close = () => {
      tunnels.delete(downstream);
      upstream.destroy();
      downstream.destroy();
    };
    tunnels.add(downstream);
    upstream.setTimeout(timeout, close);
    upstream.once("error", close);
    upstream.once("close", close);
    downstream.once("error", close);
    downstream.once("close", close);
    upstream.once("connect", () => {
      downstream.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      if (initial.length) upstream.write(initial);
      upstream.pipe(downstream);
      downstream.pipe(upstream);
    });
  });
  return () => {
    for (const socket of tunnels) socket.destroy();
  };
}
