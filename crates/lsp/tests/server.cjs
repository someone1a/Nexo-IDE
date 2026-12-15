const assert = require('node:assert/strict');
const mode = require('node:path').basename(process.cwd()).split('-').pop();
let buffer = Buffer.alloc(0);
const order = ['initialize','initialized','textDocument/didOpen',
  'textDocument/didChange','textDocument/didChange','textDocument/didChange',
  'textDocument/didClose','shutdown','exit'];
const changes = [
  {text:'x', range:{start:{line:0,character:2},end:{line:0,character:3}}},
  {text:'🙂\r\n中', range:{start:{line:0,character:0},end:{line:0,character:4}}},
  {text:'', range:{start:{line:0,character:0},end:{line:1,character:1}}},
];
let version = 1;
function reply(id,result) {
  const body = JSON.stringify({jsonrpc:'2.0',id,result});
  process.stdout.write('Content-Length: '+Buffer.byteLength(body)+'\r\n\r\n'+body);
}
function handle({method,id,params}) {
  assert.equal(method,order.shift());
  if (method === 'initialize') {
    assert.deepEqual(params.capabilities.general.positionEncodings,['utf-16']);
    reply(id,{capabilities:{positionEncoding: mode==='bad'?'utf-8':'utf-16',
      textDocumentSync:mode==='full'?1:{openClose:true,change:2}}});
  } else if (method === 'textDocument/didOpen') {
    assert.equal(params.textDocument.languageId,'typescript');
    assert.equal(params.textDocument.version,1);
    assert.equal(params.textDocument.text,'🙂ab');
  } else if (method === 'textDocument/didChange') {
    assert.equal(params.textDocument.version,++version);
    const change = changes.shift();
    assert.deepEqual(params.contentChanges,mode==='full'?[{text:version===2?'🙂xb':change.text}]:[change]);
  } else if (method === 'shutdown') {
    if (mode!=='hang') reply(id,null);
  } else if (method === 'exit') process.exit(0);
}
process.stdin.on('data', chunk => {
  buffer = Buffer.concat([buffer,chunk]);
  for (;;) {
    const end = buffer.indexOf('\r\n\r\n');
    if (end<0) return;
    const size = Number(buffer.subarray(0,end).toString().split(':')[1]);
    const next = end+4+size;
    if (buffer.length<next) return;
    handle(JSON.parse(buffer.subarray(end+4,next)));
    buffer=buffer.subarray(next);
  }
});
