// SSE 事件流解析与断线续传客户端（支持 Last-Event-ID、严格序号去重、重连状态与会话过期通知）。

export function parseSseBlock(block) {
  const lines = block.split(/\r?\n/);
  let id = null;
  let eventName = 'message';
  const dataLines = [];
  for (const line of lines) {
    if (!line || line.startsWith(':')) continue;
    const colon = line.indexOf(':');
    const field = colon === -1 ? line : line.slice(0, colon);
    const rawValue = colon === -1 ? '' : line.slice(colon + 1);
    const value = rawValue.startsWith(' ') ? rawValue.slice(1) : rawValue;
    if (field === 'id') id = Number(value) || value;
    else if (field === 'event') eventName = value;
    else if (field === 'data') dataLines.push(value);
  }
  if (dataLines.length === 0) return null;
  const raw = dataLines.join('\n');
  let payload = raw;
  try {
    payload = JSON.parse(raw);
  } catch {
    // 保留原始文本
  }
  return { id, event: eventName, data: payload };
}

export class SseLineDecoder {
  constructor() {
    this.buffer = '';
  }

  push(chunk) {
    this.buffer += chunk;
    const frames = [];
    let sep;
    while ((sep = this.buffer.search(/\r?\n\r?\n/)) !== -1) {
      const match = this.buffer.slice(sep).match(/^\r?\n\r?\n/);
      const block = this.buffer.slice(0, sep);
      this.buffer = this.buffer.slice(sep + (match ? match[0].length : 2));
      const parsed = parseSseBlock(block);
      if (parsed) frames.push(parsed);
    }
    return frames;
  }
}

export class SessionEventStream {
  constructor(sessionId, { onEvent, onOpen, onClose, onError, onReconnecting, onExpired }) {
    this.sessionId = sessionId;
    this.onEvent = onEvent;
    this.onOpen = onOpen;
    this.onClose = onClose;
    this.onError = onError;
    this.onReconnecting = onReconnecting;
    this.onExpired = onExpired;
    this.lastEventId = 0;
    this.closed = false;
    this.controller = null;
    this.reconnectTimer = null;
  }

  start() {
    this.closed = false;
    this._connect();
  }

  stop() {
    this.closed = true;
    clearTimeout(this.reconnectTimer);
    if (this.controller) {
      this.controller.abort();
      this.controller = null;
    }
  }

  async _connect() {
    if (this.closed) return;
    this.controller = new AbortController();
    const url = `/api/sessions/${encodeURIComponent(this.sessionId)}/events?last_event_id=${this.lastEventId}`;
    try {
      const resp = await fetch(url, {
        headers: {
          Accept: 'text/event-stream',
          ...(this.lastEventId > 0 ? { 'Last-Event-ID': String(this.lastEventId) } : {}),
        },
        signal: this.controller.signal,
      });
      if (resp.status === 404 || resp.status === 410) {
        this.closed = true;
        if (this.onExpired) this.onExpired();
        return;
      }
      if (!resp.ok || !resp.body) {
        throw new Error(`SSE 连接失败 (${resp.status})`);
      }
      if (this.onOpen) this.onOpen();
      const reader = resp.body.getReader();
      const textDecoder = new TextDecoder();
      const sseDecoder = new SseLineDecoder();
      let ended = false;
      while (!this.closed) {
        const { done, value } = await reader.read();
        if (done) break;
        const text = textDecoder.decode(value, { stream: true });
        for (const frame of sseDecoder.push(text)) {
          if (typeof frame.id === 'number') {
            if (frame.id <= this.lastEventId) continue;
            this.lastEventId = frame.id;
          }
          if (frame.event === 'session_ended') ended = true;
          if (this.onEvent) this.onEvent(frame);
        }
      }
      if (ended || this.closed) {
        if (this.onClose) this.onClose();
        return;
      }
      if (this.onReconnecting) this.onReconnecting();
      this.reconnectTimer = setTimeout(() => this._connect(), 1200);
    } catch (err) {
      if (this.closed || err?.name === 'AbortError') return;
      if (this.onReconnecting) this.onReconnecting();
      if (this.onError) this.onError(err);
      this.reconnectTimer = setTimeout(() => this._connect(), 2000);
    }
  }
}
