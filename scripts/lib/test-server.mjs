// A web server on this computer for `test-programs.mjs`, in a process of its own: `spawnSync` stops everything here.
//
// usage: node scripts/lib/test-server.mjs [key.pem cert.pem]
// It prints its port, and it ends when its input ends.

import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';

const [key, cert] = process.argv.slice(2);

function answer(req, res) {
  const url = new URL(req.url, 'http://here');
  const q = url.searchParams;
  const parts = [];
  req.on('data', (d) => parts.push(d));
  req.on('end', () => {
    const body = Buffer.concat(parts);
    const text = (code, s, headers = {}) => res.writeHead(code, { 'Content-Type': 'text/plain', ...headers }).end(s);
    switch (url.pathname) {
      case '/hello': return text(200, 'hello\n');
      // Like a registry of packages, with a field for everything this one says.
      case '/packages/x/latest': return text(200, '{"name": "x", "version": "1.3.0", "dist": {"size": 1.5e3}, "tags": [null, true]}');
      case '/packages/@s%2Fy/latest': return text(200, '{"version": "3.0.0-rc.1"}');
      case '/packages/bad/latest': return text(200, '{"version": 3}');
      // Everything that came in, one thing per line.
      case '/echo': {
        const lines = [`${req.method} ${req.url}`];
        for (let i = 0; i < req.rawHeaders.length; i += 2) lines.push(`${req.rawHeaders[i].toLowerCase()}: ${req.rawHeaders[i + 1]}`);
        return text(200, [...lines.filter((l) => !l.startsWith('host:')).sort(), `body ${body.toString('hex')}`].join('\n') + '\n');
      }
      case '/status': return text(Number(q.get('code')), q.get('code') === '204' ? undefined : 'what it says', { 'WWW-Authenticate': 'Basic realm="here"' });
      case '/to': return text(Number(q.get('code') ?? 302), 'go on', { Location: q.get('url') });
      case '/loop': return text(302, '', { Location: '/loop' });
      case '/headers': return text(200, 'x', { 'X-One': '  a: b  ', 'Set-Cookie': ['a=1', 'b=2'], 'X-Empty': '' });
      case '/bytes': return res.writeHead(200).end(Buffer.from([0, 0xff, 10, 13, 0]));
      case '/many': {
        // In parts and without a length.
        const n = Number(q.get('n'));
        for (let i = 0; i < n; i += 65536) res.write(Buffer.alloc(Math.min(65536, n - i), 'x'));
        return res.end();
      }
      case '/late': return void setTimeout(() => text(200, 'late'), 20_000).unref();
      // A byte now and then: each comes in time, all of them together do not.
      case '/drip': {
        const t = setInterval(() => res.write('x'), 100);
        return void res.on('close', () => clearInterval(t));
      }
      case '/cut': {
        res.writeHead(200, q.has('parts') ? {} : { 'Content-Length': 100 });
        res.write('only this');
        return void setTimeout(() => res.destroy(), 50);
      }
      case '/nothing': return void req.socket.destroy();
      default: return text(404, 'not here');
    }
  });
}

const server = key ? https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, answer) : http.createServer(answer);
server.listen(0, '127.0.0.1', () => console.log(server.address().port));
process.stdin.on('end', () => process.exit(0)).resume();
