// @vitest-environment node
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { assertNotUpstream } from './dev-db-refresh.mjs';

const SCRIPT = fileURLToPath(new URL('./dev-db-refresh.mjs', import.meta.url));
let home;
let root;
let source;
let dev;

/** Runs the real script with every platform's app-data root inside the temp home. */
function run() {
  return spawnSync(process.execPath, [SCRIPT], {
    encoding: 'utf8',
    env: { ...process.env, HOME: home, USERPROFILE: home, APPDATA: root, XDG_DATA_HOME: root, ATHENAEUM_APP_DATA_DIR: '' },
  });
}

/** Every file under the source folder with its bytes. */
function sourceFiles() {
  return fs.readdirSync(source).sort().map((f) => [f, fs.readFileSync(path.join(source, f)).toString('base64')]);
}

beforeEach(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), 'dev-db-refresh-'));
  root = process.platform === 'darwin' ? path.join(home, 'Library', 'Application Support') : path.join(home, 'data');
  source = path.join(root, 'com.vsharifov.athenaeum');
  dev = path.join(root, 'com.masslessparticle.athenaeum.dev');
  fs.mkdirSync(source, { recursive: true });
  const db = new DatabaseSync(path.join(source, 'athenaeum.db'));
  db.exec(`PRAGMA journal_mode = WAL;
    CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
    INSERT INTO settings VALUES ('account.device_id', 'd'), ('blink.threads', '4');
    CREATE TABLE sync_outbound (id INTEGER); INSERT INTO sync_outbound VALUES (1);`);
  db.close();
});

afterEach(() => fs.rmSync(home, { recursive: true, force: true }));

function expectRefreshed() {
  const db = new DatabaseSync(path.join(dev, 'athenaeum.db'));
  expect(db.prepare('SELECT key FROM settings').all().map((r) => r.key)).toEqual(['blink.threads']);
  expect(db.prepare('SELECT COUNT(*) AS n FROM sync_outbound').get().n).toBe(0);
  db.close();
}

describe('dev-db-refresh', () => {
  it("copies the normal Athenaeum's catalog into the fork's .dev folder and leaves the source as it was", () => {
    const before = sourceFiles();
    const r = run();
    expect(r.status, r.stderr).toBe(0);
    expectRefreshed();
    expect(sourceFiles()).toEqual(before);
  });

  it('reads a catalog the app has open, uncheckpointed rows included, without changing it', () => {
    const live = new DatabaseSync(path.join(source, 'athenaeum.db'));
    live.exec("DELETE FROM settings WHERE key = 'blink.threads'; INSERT INTO settings VALUES ('blink.threads', '8');");
    const before = sourceFiles();
    const r = run();
    const after = sourceFiles();
    const dev8 = new DatabaseSync(path.join(dev, 'athenaeum.db'));
    expect(dev8.prepare("SELECT value FROM settings WHERE key = 'blink.threads'").get().value).toBe('8');
    dev8.close();
    live.close();
    expect(r.status, r.stderr).toBe(0);
    expect(after).toEqual(before);
    expectRefreshed();
  });

  it('refuses when the .dev folder is a link into the normal Athenaeum', () => {
    fs.symlinkSync(source, dev, 'junction');
    const before = sourceFiles();
    const r = run();
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("refusing to write to the normal Athenaeum's folder");
    expect(sourceFiles()).toEqual(before);
  });

  it('says so when there is no catalog to copy', () => {
    fs.rmSync(path.join(source, 'athenaeum.db'));
    const r = run();
    expect(r.status).toBe(1);
    expect(r.stderr).toContain('nothing to snapshot');
    expect(fs.existsSync(dev)).toBe(false);
  });

  it('leaves no copy with the normal app\'s identity when it fails', () => {
    // No database at all, and one whose identity cannot be wiped.
    const spoil = [
      () => fs.writeFileSync(path.join(source, 'athenaeum.db'), Buffer.alloc(8192, 7)),
      () => {
        const db = new DatabaseSync(path.join(source, 'athenaeum.db'));
        db.exec("CREATE TRIGGER keep BEFORE DELETE ON settings BEGIN SELECT RAISE(ABORT, 'kept'); END");
        db.close();
      },
    ];
    for (const how of spoil.reverse()) {
      how();
      const before = sourceFiles();
      const r = run();
      expect(r.status).toBe(1);
      expect(r.stderr).toContain('dev catalog not refreshed');
      expect(fs.readdirSync(dev)).toEqual([]);
      expect(sourceFiles()).toEqual(before);
    }
  });

  it('no spelling of an upstream folder is a target', () => {
    for (const name of ['com.vsharifov.athenaeum', 'com.vsharifov.athenaeum.dev', 'COM.VSHARIFOV.ATHENAEUM']) {
      expect(() => assertNotUpstream(path.join(root, name, 'x', 'athenaeum.db'))).toThrow('refusing');
    }
    expect(() => assertNotUpstream(path.join(dev, 'athenaeum.db'))).not.toThrow();
  });
});
