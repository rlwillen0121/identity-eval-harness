import { createServer } from 'node:http';

export class Fault extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

export async function listen(handler) {
  const server = createServer(async (req, res) => {
    try {
      if (req.headers.origin) throw new Fault(403, 'Local API clients only');
      let body;
      if (['PUT', 'PATCH', 'POST'].includes(req.method)) {
        let size = 0;
        const chunks = [];
        for await (const chunk of req) {
          size += chunk.length;
          if (size > 32768) throw new Fault(413, 'Body exceeds 32 KiB');
          chunks.push(chunk);
        }
        if (size) {
          if (!/^application\/(scim\+)?json(?:;|$)/i.test(req.headers['content-type'] ?? '')) {
            throw new Fault(415, 'Expected JSON');
          }
          try { body = JSON.parse(Buffer.concat(chunks).toString()); }
          catch { throw new Fault(400, 'Malformed JSON'); }
        }
      }
      const url = new URL(req.url, 'http://localhost');
      const [status, value] = await handler(req, url, body);
      res.writeHead(status, { 'content-type': url.pathname.startsWith('/scim/') ? 'application/scim+json' : 'application/json' });
      res.end(value === undefined ? undefined : JSON.stringify(value));
    } catch (error) {
      res.writeHead(error.status ?? 500, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: error.status ? error.message : 'Internal service error' }));
    }
  });
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  return server;
}
