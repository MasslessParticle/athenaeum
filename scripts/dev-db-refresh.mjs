#!/usr/bin/env node
// Refresh the fork's dev catalog from the normal Athenaeum's:
//   npm run dev:db-refresh
//
// Copies <normal Athenaeum>/athenaeum.db (and its -wal) into the fork's .dev
// app-data dir, wipes the identity-bound transfer tables in the copy (the dev
// tree has its own sync identity — inherited outbound rows would be resurrected at startup pointing
// at payload dirs that don't exist there) and wipes the identity-bound settings
// rows (mirroring api/account.rs::clear_local_session plus the peer/relay
// caches a fresh device must re-fetch from the hub). Never touches sync/,
// account/, or logs/. Needs only Node (node:sqlite).
//
// The normal Athenaeum's folder is read and never written: its files are copied
// as files (SQLite, even read-only, writes the -shm beside a catalog it opens),
// every write goes to a folder that `assertNotUpstream` accepted, and the star
// catalogs are not linked (upstream's script does), because the fork's downloads
// would then land in the normal app's folder.
// Spec: docs/superpowers/specs/2026-08-09-dev-prod-data-separation-design.md

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';

// The catalog to copy FROM: the normal (upstream) Athenaeum's release folder.
const SOURCE_IDENT = 'com.vsharifov.athenaeum';
// The folder to copy INTO: this fork's debug build
// (athenaeum_core::paths::APP_DATA_DIR_NAME_DEV; tests/fork_identity.rs pins it).
const TARGET_IDENT = 'com.masslessparticle.athenaeum.dev';

// The same 8 tables as sync::store::TRANSFER_TABLES (see schema.rs test
// batch_upgrade_wipes_transfer_tables_once_and_spares_catalog). Order is not
// FK-significant (that store declares no FKs between them); kept stable for diffability.
const TRANSFER_TABLES = [
  'sync_outbound_files',
  'sync_inbound_files',
  'sync_events',
  'sync_receipts',
  'sync_sources',
  'sync_history',
  'sync_outbound',
  'sync_inbound',
];

// Identity-bound settings rows, deleted in the same transaction as the table
// wipe. Settings precedence is runtime > DB > default, so every copied row here
// outranks the debug build's own default:
//   - `account.hub_url` would silently point dev at the PRODUCTION hub instead
//     of its debug test-hub default.
//   - the rest mirror api/account.rs::clear_local_session (email + device id,
//     and the pairing caches it drops via clear_sync_caches) plus the remaining
//     account-derived peer caches. `api::sync::account_signed_in` is
//     settings-only — it reads `account.device_id` and nothing else — and gates
//     autostart_if_enabled, so an inherited device id boots the dev app's sync
//     receiver + iroh transport as a "signed-in" device that holds no token
//     (the token lives in the OS keychain, which is never copied) while serving
//     prod-derived peer/relay caches.
// Key literals verified against crates/athenaeum-core/src/settings/mod.rs::keys.
const IDENTITY_SETTINGS_KEYS = [
  'account.hub_url',
  'account.email',
  'account.device_id',
  'sync.cached_peer_node_id',
  'sync.cached_relay_map',
  'sync.authorized_peer_ids',
  'sync.device_names',
  'sync.peer_capabilities',
];

function appDataRoot() {
  if (process.platform === 'darwin') return path.join(os.homedir(), 'Library', 'Application Support');
  if (process.platform === 'win32') return process.env.APPDATA;
  return process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local', 'share');
}

/** `p` with every link in its existing part followed (a junction may lead anywhere). */
function resolveLinks(p) {
  const rest = [];
  let head = path.resolve(p);
  while (!fs.lstatSync(head, { throwIfNoEntry: false })) {
    const parent = path.dirname(head);
    if (parent === head) return path.resolve(p);
    rest.unshift(path.basename(head));
    head = parent;
  }
  return path.join(fs.realpathSync.native(head), ...rest);
}

/** Throws when `p`, as spelled or with links followed, lies in a folder of the normal Athenaeum. */
export function assertNotUpstream(p) {
  for (const spelling of [path.resolve(p), resolveLinks(p)]) {
    if (spelling.split(/[\\/]/).some((part) => part.toLowerCase().startsWith('com.vsharifov.'))) {
      throw new Error(`refusing to write to the normal Athenaeum's folder: ${spelling}`);
    }
  }
}

async function hashFile(p) {
  if (!fs.existsSync(p)) return null;
  const hash = createHash('sha256');
  await pipeline(fs.createReadStream(p), hash);
  return hash.digest('hex');
}

export async function refresh(root) {
  const sourceDb = path.join(root, SOURCE_IDENT, 'athenaeum.db');
  const devDir = path.join(root, TARGET_IDENT);
  const devDb = path.join(devDir, 'athenaeum.db');
  assertNotUpstream(devDb);

  if (!fs.existsSync(sourceDb)) throw new Error(`no catalog at ${sourceDb} — nothing to snapshot`);
  fs.mkdirSync(devDir, { recursive: true });

  // A stale WAL/SHM pair from a previous dev run must not shadow the fresh copy.
  const remove = () => { for (const suffix of ['', '-wal', '-shm']) fs.rmSync(devDb + suffix, { force: true }); };
  remove();
  try {
    await copyAndWipe(sourceDb, devDb);
  } catch (err) {
    // Until the wipe is through, the copy is signed in as the normal app: the next dev start must not find it.
    try {
      remove();
    } catch (left) {
      throw new Error(`${err.message}; the copy still has the normal app's identity and could not be removed, delete ${devDb} by hand (${left.message})`);
    }
    throw err;
  }
  console.log('done — dev catalog refreshed (fresh sync identity, signed-out account) — close the dev app before re-running');
  console.log('the copy still names your real image folders: deleting or archiving in the dev app acts on the real files');
}

async function copyAndWipe(sourceDb, devDb) {
  for (const suffix of ['', '-wal']) {
    if (fs.existsSync(sourceDb + suffix)) fs.copyFileSync(sourceDb + suffix, devDb + suffix);
  }
  // A running app may write between the two copies: the pair is one moment of the catalog only if neither has changed.
  for (const suffix of ['', '-wal']) {
    if ((await hashFile(sourceDb + suffix)) !== (await hashFile(devDb + suffix))) {
      throw new Error('the catalog changed while it was being copied — close Athenaeum and run this again');
    }
  }
  console.log(`snapshot: ${sourceDb} -> ${devDb}`);

  const dev = new DatabaseSync(devDb);
  try {
    const check = dev.prepare('PRAGMA quick_check(1)').get().quick_check;
    if (check !== 'ok') throw new Error(`the copied catalog is damaged: ${check}`);
    // A catalog predating the batch model lacks some of these tables; wiping only
    // what exists keeps the transaction from aborting and leaving an unwiped copy
    // (mirrors the table_present guard in sync::store::wipe_transfer_bookkeeping_on_upgrade).
    const present = new Set(dev.prepare("SELECT name FROM sqlite_master WHERE type='table'").all().map((r) => r.name));
    const toWipe = TRANSFER_TABLES.filter((t) => present.has(t));
    const keyList = IDENTITY_SETTINGS_KEYS.map((k) => `'${k}'`).join(', ');
    dev.exec(
      ['BEGIN;', ...toWipe.map((t) => `DELETE FROM ${t};`), `DELETE FROM settings WHERE key IN (${keyList});`, 'COMMIT;'].join(' '),
    );
    console.log(`wiped transfer state: ${toWipe.join(', ')}`);
    console.log(`wiped identity settings: ${IDENTITY_SETTINGS_KEYS.join(', ')}`);
  } finally {
    dev.close();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href) {
  if (process.env.ATHENAEUM_APP_DATA_DIR) {
    console.warn(
      'note: ATHENAEUM_APP_DATA_DIR is set — this script ignores it and always refreshes the platform .dev tree; an app started with that override reads a different directory.',
    );
  }
  const root = appDataRoot();
  if (!root) {
    console.error('could not resolve the app-data root (APPDATA unset?) — set it and re-run.');
    process.exit(1);
  }
  try {
    await refresh(root);
  } catch (err) {
    console.error(`dev catalog not refreshed: ${err.message}`);
    process.exit(1);
  }
}
