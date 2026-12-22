import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

/** An EventSource the test drives: it opens, drops and gives up on command. */
class FakeEventSource extends EventTarget {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 2;
  static all: FakeEventSource[] = [];

  readyState = FakeEventSource.CONNECTING;

  constructor(readonly url: string) {
    super();
    FakeEventSource.all.push(this);
  }

  close(): void {
    this.readyState = FakeEventSource.CLOSED;
  }

  open(): void {
    this.readyState = FakeEventSource.OPEN;
    this.dispatchEvent(new Event('open'));
  }

  /** The connection dropped; the browser is already connecting again. */
  drop(): void {
    this.readyState = FakeEventSource.CONNECTING;
    this.dispatchEvent(new Event('error'));
  }

  /** An answer other than 200: the browser gives up for good. */
  fail(): void {
    this.readyState = FakeEventSource.CLOSED;
    this.dispatchEvent(new Event('error'));
  }

  emit(event: string, payload: unknown): void {
    this.dispatchEvent(new MessageEvent(event, { data: JSON.stringify(payload) }));
  }
}

const sources = () => FakeEventSource.all;
const latest = () => FakeEventSource.all[FakeEventSource.all.length - 1];
const live = () => sources().filter((s) => s.readyState !== FakeEventSource.CLOSED);

/** Longer than any delay between two tries. */
const LONG_MS = 10 * 60_000;

let http: typeof import('./http');
let warn: ReturnType<typeof vi.spyOn>;

beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal('EventSource', FakeEventSource);
  FakeEventSource.all = [];
  warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.spyOn(console, 'info').mockImplementation(() => {});
  // The connection is module state: every test starts with a module of its own.
  vi.resetModules();
  http = await import('./http');
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('shared event stream', () => {
  it('opens again after the browser gave up, and serves every registration exactly once', async () => {
    const a = vi.fn();
    const b = vi.fn();
    const other = vi.fn();
    await http.httpApi.listen('scan', a);
    await http.httpApi.listen('scan', b);
    await http.httpApi.listen('stack', other);
    latest().open();

    latest().fail();
    expect(sources()).toHaveLength(1); // not at once
    vi.advanceTimersByTime(1000);
    expect(sources()).toHaveLength(2);
    latest().open();
    latest().emit('scan', { n: 1 });
    latest().emit('stack', { n: 2 });

    expect(a.mock.calls).toEqual([[{ n: 1 }]]);
    expect(b.mock.calls).toEqual([[{ n: 1 }]]);
    expect(other.mock.calls).toEqual([[{ n: 2 }]]);
  });

  it('waits longer after each failed try, up to 30 s, and starts short again after an open', async () => {
    await http.httpApi.listen('scan', vi.fn());
    const expectReopenAfter = (ms: number) => {
      const before = sources().length;
      latest().fail();
      vi.advanceTimersByTime(ms - 1);
      expect(sources()).toHaveLength(before);
      vi.advanceTimersByTime(1);
      expect(sources()).toHaveLength(before + 1);
    };
    for (const ms of [1000, 2000, 4000, 8000, 16_000, 30_000, 30_000]) expectReopenAfter(ms);
    latest().open();
    expectReopenAfter(1000);
  });

  it('logs an outage once, not every try', async () => {
    await http.httpApi.listen('scan', vi.fn());
    for (let i = 0; i < 4; i++) {
      latest().fail();
      vi.advanceTimersByTime(30_000);
    }
    expect(sources()).toHaveLength(5);
    expect(warn).toHaveBeenCalledTimes(1);

    latest().open();
    latest().fail();
    expect(warn).toHaveBeenCalledTimes(2);
  });

  it('keeps registrations made and dropped while the stream is closed', async () => {
    const stays = vi.fn();
    const goes = vi.fn();
    const comes = vi.fn();
    const comesToo = vi.fn();
    await http.httpApi.listen('scan', stays);
    const dropGoes = await http.httpApi.listen('stack', goes);
    latest().open();
    latest().fail();

    dropGoes();
    await http.httpApi.listen('export', comes);
    await http.httpApi.listen('scan', comesToo);
    expect(sources()).toHaveLength(1); // a new listener does not jump the wait

    vi.advanceTimersByTime(1000);
    expect(sources()).toHaveLength(2);
    latest().open();
    latest().emit('scan', 1);
    latest().emit('stack', 2);
    latest().emit('export', 3);
    expect(stays.mock.calls).toEqual([[1]]);
    expect(comesToo.mock.calls).toEqual([[1]]);
    expect(comes.mock.calls).toEqual([[3]]);
    expect(goes).not.toHaveBeenCalled();
  });

  it('never holds a second connection while one is connecting or open', async () => {
    await http.httpApi.listen('scan', vi.fn());
    latest().fail();
    vi.advanceTimersByTime(1000);
    expect(sources()).toHaveLength(2);

    await http.httpApi.listen('stack', vi.fn()); // connecting
    vi.advanceTimersByTime(LONG_MS);
    expect(sources()).toHaveLength(2);
    latest().open();
    await http.httpApi.listen('export', vi.fn()); // open
    vi.advanceTimersByTime(LONG_MS);
    expect(sources()).toHaveLength(2);
    expect(live()).toHaveLength(1);
  });

  it('does not open again, and leaves no timer, once the last listener is gone', async () => {
    const drop = await http.httpApi.listen('scan', vi.fn());
    latest().open();
    latest().fail();
    expect(vi.getTimerCount()).toBe(1);

    drop();
    expect(vi.getTimerCount()).toBe(0);
    vi.advanceTimersByTime(LONG_MS);
    expect(sources()).toHaveLength(1);

    // The next listener connects at once, as on a fresh page.
    await http.httpApi.listen('scan', vi.fn());
    expect(sources()).toHaveLength(2);
  });

  it('rebuilds the connection when the API key changes', async () => {
    const handler = vi.fn();
    await http.httpApi.listen('scan', handler);
    latest().open();
    http.setApiKey('k 1');

    expect(sources()).toHaveLength(2);
    expect(sources()[0].readyState).toBe(FakeEventSource.CLOSED);
    expect(latest().url).toBe('/api/events?api_key=k%201');
    latest().open();
    latest().emit('scan', 1);
    expect(handler.mock.calls).toEqual([[1]]);
  });

  it('rebuilds at once when the API key changes while a reopen is waiting', async () => {
    const handler = vi.fn();
    await http.httpApi.listen('scan', handler);
    latest().fail();
    http.setApiKey('k');

    expect(sources()).toHaveLength(2);
    expect(latest().url).toBe('/api/events?api_key=k');
    expect(vi.getTimerCount()).toBe(0); // the waiting reopen is dropped
    latest().open();
    vi.advanceTimersByTime(LONG_MS);
    expect(sources()).toHaveLength(2);
    latest().emit('scan', 1);
    expect(handler.mock.calls).toEqual([[1]]);
  });

  it('ignores a late error of a connection that was already replaced', async () => {
    await http.httpApi.listen('scan', vi.fn());
    const old = latest();
    http.setApiKey('k');
    latest().open();
    old.fail();
    expect(vi.getTimerCount()).toBe(0);
    expect(live()).toHaveLength(1);
  });

  it('leaves a dropped connection to the browser', async () => {
    const handler = vi.fn();
    await http.httpApi.listen('scan', handler);
    latest().open();
    latest().drop();

    expect(vi.getTimerCount()).toBe(0);
    vi.advanceTimersByTime(LONG_MS);
    expect(sources()).toHaveLength(1);
    expect(warn).not.toHaveBeenCalled();
    latest().open();
    latest().emit('scan', 1);
    expect(handler.mock.calls).toEqual([[1]]);
  });
});
