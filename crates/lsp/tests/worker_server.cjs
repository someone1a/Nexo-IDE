const fs = require('node:fs');
let buffer = Buffer.alloc(0);
const docs = new Map();
fs.appendFileSync('started', process.pid + '\n');

function send(message) {
  const body = JSON.stringify({jsonrpc: '2.0', ...message});
  process.stdout.write('Content-Length: ' + Buffer.byteLength(body) + '\r\n\r\n' + body);
}

function handle({id, method, params}) {
  const doc = params?.textDocument;
  switch (method) {
    case 'initialize':
      send({id, result: {capabilities: {
        textDocumentSync: 1, completionProvider: {}, hoverProvider: true,
      }}});
      break;
    case 'textDocument/didOpen':
    case 'textDocument/didChange': {
      const text = doc.text ?? params.contentChanges[0].text;
      docs.set(doc.uri, text);
      send({method: 'textDocument/publishDiagnostics', params: {
        uri: doc.uri, version: doc.version, diagnostics: [{
          range: {start: {line: 0, character: 0}, end: {line: 0, character: 2}},
          severity: 2, message: text,
        }],
      }});
      break;
    }
    case 'textDocument/completion':
      send({id, result: [{label: docs.get(doc.uri)}]});
      break;
    case 'textDocument/hover':
      if (docs.get(doc.uri) === 'block') fs.writeFileSync('blocked', String(process.pid));
      else send({id, result: {contents: docs.get(doc.uri)}});
      break;
    case 'textDocument/didClose':
      docs.delete(doc.uri);
      fs.writeFileSync('closed', '');
      break;
    case 'shutdown':
      send({id, result: null});
      break;
    case 'exit':
      fs.writeFileSync('exited', '');
      process.exit(0);
  }
}

process.stdin.on('data', chunk => {
  buffer = Buffer.concat([buffer, chunk]);
  for (;;) {
    const end = buffer.indexOf('\r\n\r\n');
    if (end < 0) return;
    const next = end + 4 + Number(buffer.subarray(0, end).toString().split(':')[1]);
    if (buffer.length < next) return;
    handle(JSON.parse(buffer.subarray(end + 4, next)));
    buffer = buffer.subarray(next);
  }
});
