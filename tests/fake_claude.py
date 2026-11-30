"""A stand-in for the `claude` program, for tests/claude_code.rs: speaks the stream-json lines Claude Code prints
and calls one tool over the socket it was pointed at, the way Claude Code reaches a server of tools."""
import json
import os
import socket
import sys

args = sys.argv[1:]
if args[:2] == ['auth', 'status']:
    print(json.dumps({'loggedIn': os.environ.get('FAKE_SIGNED_OUT') is None, 'authMethod': 'claude.ai'}))
    sys.exit(0)


def arg(name):
    return args[args.index(name) + 1] if name in args else None


def out(event):
    print(json.dumps(event, ensure_ascii=False), flush=True)


def said(event):
    out({'type': 'stream_event', 'event': event, 'parent_tool_use_id': None})


def message(blocks, stop):
    said({'type': 'message_start', 'message': {'usage': {'input_tokens': 10}}})
    for i, b in enumerate(blocks):
        if b['type'] == 'text':
            said({'type': 'content_block_start', 'index': i, 'content_block': {'type': 'text', 'text': ''}})
            for piece in (b['text'][:2], b['text'][2:]):
                said({'type': 'content_block_delta', 'index': i, 'delta': {'type': 'text_delta', 'text': piece}})
        else:
            said({'type': 'content_block_start', 'index': i, 'content_block': {'type': 'tool_use', 'id': b['id'], 'name': b['name'], 'input': {}}})
            said({'type': 'content_block_delta', 'index': i, 'delta': {'type': 'input_json_delta', 'partial_json': json.dumps(b['input'])}})
        said({'type': 'content_block_stop', 'index': i})
    said({'type': 'message_delta', 'delta': {'stop_reason': stop}, 'usage': {'output_tokens': 5}})
    said({'type': 'message_stop'})


session = arg('--resume') or arg('--session-id')
user = json.loads(sys.stdin.readline())['message']['content']
text = ' '.join(b.get('text') or f"[{b['type']}]" for b in user)
with open(os.environ['FAKE_LOG'], 'a') as log:
    log.write(json.dumps({'args': args, 'user': text, 'cwd': os.getcwd(), 'system': open(arg('--system-prompt-file')).read() if arg('--system-prompt-file') else None,
                          'env': sorted(k for k in os.environ if k.startswith(('ANTHROPIC', 'CLAUDE')))}, ensure_ascii=False) + '\n')

# A message with a file in it that this Claude Code does not take.
if any(b['type'] == 'document' and 'refuse' in b.get('title', '') for b in user):
    out({'type': 'result', 'subtype': 'success', 'is_error': True, 'result': 'Could not process the document'})
    sys.exit(1)

if 'fail' in text:
    out({'type': 'result', 'subtype': 'success', 'is_error': True, 'result': 'Failed to authenticate: OAuth session expired'})
    sys.exit(1)

if arg('--resume') and 'record' not in text.lower():
    message([{'type': 'text', 'text': f'接着说：{text}'}], 'end_turn')
else:
    server = json.loads(arg('--mcp-config'))['mcpServers']['harness']
    sock = socket.socket(socket.AF_UNIX)
    sock.connect(server['args'][1])
    lines = sock.makefile('rw')

    def ask(n, method, params):
        lines.write(json.dumps({'jsonrpc': '2.0', 'id': n, 'method': method, 'params': params}) + '\n')
        lines.flush()
        return json.loads(lines.readline())['result']

    ask(1, 'initialize', {'protocolVersion': '2025-06-18'})
    tools = [t['name'] for t in ask(2, 'tools/list', {})['tools']]
    calls = [{'type': 'tool_use', 'id': f'toolu_{session[:4]}_{i}', 'name': 'mcp__harness__' + name, 'input': {'id': 7 + i}} for i, name in enumerate(tools[:2])]
    message([{'type': 'text', 'text': '我查一下'}] + calls, 'tool_use')
    # One call at a time, the second without saying which call it is.
    first = ask(3, 'tools/call', {'name': tools[0], 'arguments': {'id': 7}, '_meta': {'claudecode/toolUseId': calls[0]['id']}})
    second = ask(4, 'tools/call', {'name': tools[1], 'arguments': {'id': 8}}) if len(tools) > 1 else {'content': [{'text': ''}]}
    message([{'type': 'text', 'text': f"查到了：{first['content'][0]['text']}；{second['content'][0]['text']}（出错：{second.get('isError')}）"}], 'end_turn')

out({'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'done', 'session_id': session, 'usage': {}})
sys.stdin.read()
