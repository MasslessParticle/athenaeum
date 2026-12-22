import { api } from './index';
import type { ImportEdit, ImportOptions, ImportPlanPage, ImportRun } from '../types/import';

// The import commands (`docs/design/2026-12-21-import.md`, "Commands").

export async function listImports(): Promise<ImportRun[]> {
  return api.invoke<ImportRun[]>('list_imports');
}

export async function scanImportSource(sourcePath: string, libraryPath?: string | null): Promise<ImportRun> {
  return api.invoke<ImportRun>('scan_import_source', { sourcePath, libraryPath: libraryPath ?? null });
}

export async function getImportPlan(
  runId: number,
  page: { groupId?: string; failedOnly?: boolean; offset: number; limit: number } = { offset: 0, limit: 0 },
): Promise<ImportPlanPage> {
  return api.invoke<ImportPlanPage>('get_import_plan', {
    runId,
    groupId: page.groupId ?? null,
    offset: page.offset,
    limit: page.limit,
    failedOnly: page.failedOnly ?? false,
  });
}

/** Which frames an edit is for: a whole group, or frames by id. */
export type ImportEditTarget = { groupId: string } | { itemIds: number[] };

export async function editImportItems(runId: number, target: ImportEditTarget, edit: ImportEdit): Promise<ImportPlanPage> {
  return api.invoke<ImportPlanPage>('edit_import_items', { runId, ...target, edit });
}

/** Without a run the options are only saved for the next import, and the answer is `null`. */
export async function setImportOptions(runId: number | null, options: ImportOptions): Promise<ImportPlanPage | null> {
  return api.invoke<ImportPlanPage | null>('set_import_options', { runId, options });
}

export async function getImportOptions(): Promise<ImportOptions> {
  return api.invoke<ImportOptions>('get_import_options');
}

export async function startImport(runId: number): Promise<ImportRun> {
  return api.invoke<ImportRun>('start_import', { runId });
}

export async function cancelImport(runId: number): Promise<void> {
  await api.invoke('cancel_import', { runId });
}

export async function resumeImport(runId: number, retryFailed: boolean): Promise<ImportRun> {
  return api.invoke<ImportRun>('resume_import', { runId, retryFailed });
}

/** JPEG bytes: an `ArrayBuffer` on the desktop, a `Uint8Array` from the web server. */
export async function getImportPreview(runId: number, itemId: number): Promise<Uint8Array<ArrayBuffer>> {
  const bytes = await api.invoke<Uint8Array<ArrayBuffer> | ArrayBuffer | number[]>('get_import_preview', { runId, itemId });
  return bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
}
