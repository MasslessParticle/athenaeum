import { useCallback, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, Folder, FolderOpen, FolderPlus } from 'lucide-react';
import { DEFAULT_IMPORT_TEMPLATES, type ImportFollowUp, type ImportOptions, type ImportPlanPage, type ImportTemplates } from '../../types/import';
import { useFolderChoice } from '../../hooks/useFolderChoice';
import { FolderBrowserModal } from '../FolderBrowserModal';
import { Checkbox } from '../settings/Checkbox';
import { Bar, Button, Card, Chip, TextInput } from '../ui';
import { count, errorText, folderTree, formatSize, TEMPLATE_FIELDS, TEMPLATE_TOKENS, templateExample, type FolderNode } from './importFormat';

type ChangeOptions = (patch: (o: ImportOptions) => ImportOptions) => Promise<void>;

/** Right panel: the library folder, the room in it, the second copy, what runs after the copy, and the folders the import will make. */
export function DestinationPanel({ options, optionsError, overview, onChange, onReload, className = '' }: {
  options: ImportOptions | null;
  optionsError: string | null;
  /** `null` until a source has been read. */
  overview: ImportPlanPage | null;
  onChange: ChangeOptions;
  onReload: () => void;
  className?: string;
}) {
  return (
    <Card title="Destination" className={`flex min-h-0 flex-col overflow-auto ${className}`}>
      {optionsError ? (
        <div className="flex flex-col items-start gap-2 text-[12px]">
          <p role="alert" className="text-error">The import options could not be loaded: {optionsError}</p>
          <Button onClick={onReload}>Try again</Button>
        </div>
      ) : !options ? (
        <p className="text-[12px] text-content-faint">Loading…</p>
      ) : (
        <div className="flex flex-col gap-4 text-[12px] text-content-muted">
          <Library path={options.libraryPath} onChange={onChange} />
          {overview && options.libraryPath && <Space label="Space" needs={overview.space.requiredBytes} free={overview.space.freeBytes} fits={fits(overview, false)} />}
          <SecondCopy path={options.secondCopyPath} overview={overview} onChange={onChange} />
          <FollowUp followUp={options.followUp} onChange={onChange} />
          <Templates templates={options.templates} onChange={onChange} />
          {overview && <Folders overview={overview} />}
        </div>
      )}
    </Card>
  );
}

function Library({ path, onChange }: { path: string | null; onChange: ChangeOptions }) {
  const [error, setError] = useState<string | null>(null);
  const onError = useCallback((err: unknown) => setError(errorText(err)), []);
  const choose = useCallback((libraryPath: string) => {
    setError(null);
    onChange((o) => ({ ...o, libraryPath })).catch(onError);
  }, [onChange, onError]);
  const folder = useFolderChoice(choose, onError);
  return (
    <section aria-label="Library folder" className="flex flex-col gap-1.5">
      <h3 className="font-semibold text-content">Library folder</h3>
      {path
        ? <p className="break-all font-mono text-[11.5px] leading-[1.45] text-content">{path}</p>
        : <p>The one folder where all your frames are kept, sorted into subfolders.</p>}
      <div><Button onClick={() => void folder.choose()}><FolderOpen size={13} /> {path ? 'Change' : 'Choose library folder'}</Button></div>
      {error && <p role="alert" className="text-error">{error}</p>}
      <FolderBrowserModal {...folder.browser} scope="scan" title="Library folder" />
    </section>
  );
}

/** Off unless a folder is chosen. What stands in its way is said here too, beside the way out of it. */
function SecondCopy({ path, overview, onChange }: { path: string | null; overview: ImportPlanPage | null; onChange: ChangeOptions }) {
  const [error, setError] = useState<string | null>(null);
  const onError = useCallback((err: unknown) => setError(errorText(err)), []);
  const set = useCallback((secondCopyPath: string | null) => {
    setError(null);
    onChange((o) => ({ ...o, secondCopyPath })).catch(onError);
  }, [onChange, onError]);
  const folder = useFolderChoice(set, onError);
  const blockers = path && overview ? overview.secondBlockers : [];
  const { secondRequiredBytes, secondFreeBytes } = overview?.space ?? { secondRequiredBytes: null, secondFreeBytes: null };
  return (
    <section aria-label="Second copy" className="flex flex-col gap-1.5">
      <h3 className="font-semibold text-content">Second copy <span className="font-normal text-content-faint">optional</span></h3>
      {path
        ? <p className="break-all font-mono text-[11.5px] leading-[1.45] text-content">{path}</p>
        : <p>Put the same files on another drive too, checked the same way.</p>}
      {blockers.map((b) => <p key={b} className="break-words text-warning">{b}</p>)}
      {path && overview && secondRequiredBytes !== null && (secondFreeBytes !== null || blockers.length === 0) && (
        <Space label="Space for the second copy" needs={secondRequiredBytes} free={secondFreeBytes} fits={fits(overview, true)} />
      )}
      <div className="flex flex-wrap gap-1.5">
        <Button onClick={() => void folder.choose()}><FolderOpen size={13} /> {path ? 'Change' : 'Choose second folder'}</Button>
        {path && <Button onClick={() => set(null)}>No second copy</Button>}
      </div>
      {error && <p role="alert" className="text-error">{error}</p>}
      <FolderBrowserModal {...folder.browser} scope="scan" title="Folder for the second copy" />
    </section>
  );
}

/** Whether one place has the room. With both on one drive only their sum may be too much: that is the second copy's. */
function fits({ space: s }: ImportPlanPage, second: boolean): boolean {
  if (s.ok) return true;
  const alone = (needs: number | null, free: number | null) => needs === null || free === null || needs <= free;
  const both = alone(s.requiredBytes, s.freeBytes) && alone(s.secondRequiredBytes, s.secondFreeBytes);
  return second ? !both && alone(s.secondRequiredBytes, s.secondFreeBytes) : alone(s.requiredBytes, s.freeBytes);
}

function Space({ label, needs, free, fits: ok }: { label: string; needs: number; free: number | null; fits: boolean }) {
  return (
    <section aria-label={label} className="flex flex-col gap-1">
      <p className="flex justify-between gap-2 tabular-nums">
        {needs > 0 ? <span>Needs <span className={`font-semibold ${ok ? 'text-content' : 'text-error'}`}>{formatSize(needs)}</span> with spare</span> : <span>Needs no space</span>}
        <span>{free === null ? 'Free space unknown' : `${formatSize(free)} free`}</span>
      </p>
      {free !== null && (
        <Bar className="!h-1.5" total={Math.max(free, needs, 1)} segments={[{ value: needs, className: ok ? 'bg-accent' : 'bg-error' }]} />
      )}
    </section>
  );
}

function Folders({ overview }: { overview: ImportPlanPage }) {
  const tree = folderTree(overview.folders);
  const fresh = overview.folders.filter((f) => !f.exists).length;
  return (
    <section aria-label="Folders" className="flex min-w-0 flex-col gap-1">
      <h3 className="flex items-baseline gap-2 font-semibold text-content">
        Folders
        {overview.folders.length > 0 && <span className="font-normal text-content-faint">{[fresh > 0 && `${count(fresh)} new`, fresh < overview.folders.length && `${count(overview.folders.length - fresh)} there already`].filter(Boolean).join(', ')}</span>}
      </h3>
      {tree.length === 0
        ? <p className="text-content-faint">Tick some frames to see where they go.</p>
        : <ul className="flex flex-col">{tree.map((n) => <FolderRow key={n.path} node={n} depth={0} openTo={overview.folders.length > 40 ? 1 : 9} />)}</ul>}
    </section>
  );
}

function FolderRow({ node, depth, openTo }: { node: FolderNode; depth: number; openTo: number }) {
  const [open, setOpen] = useState(depth < openTo);
  const parent = node.children.length > 0;
  const Icon = node.exists === false ? FolderPlus : Folder;
  return (
    <li>
      <div className="flex h-[22px] items-center gap-1.5" style={{ paddingLeft: depth * 12 }}>
        {parent ? (
          <button type="button" aria-expanded={open} aria-label={`${open ? 'Close' : 'Open'} ${node.name}`} onClick={() => setOpen(!open)} className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-content-faint hover:bg-surface-hover">
            {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          </button>
        ) : <span className="w-4 shrink-0" />}
        <Icon size={13} className={`shrink-0 ${node.exists === false ? 'text-success' : 'text-content-faint'}`} />
        <span className={`min-w-0 flex-1 truncate ${parent ? 'text-content-muted' : 'text-content'}`} title={node.path}>{node.name}</span>
        {node.exists === false && <Chip tone="ok">new</Chip>}
        <span className="shrink-0 tabular-nums text-content-faint" title={formatSize(node.bytes)}>{count(node.count)}</span>
      </div>
      {parent && open && <ul>{node.children.map((c) => <FolderRow key={c.path} node={c} depth={depth + 1} openTo={openTo} />)}</ul>}
    </li>
  );
}

function Templates({ templates, onChange }: { templates: ImportTemplates; onChange: ChangeOptions }) {
  const [open, setOpen] = useState(false);
  return (
    <section aria-label="Folder names">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex items-center gap-1 font-semibold text-content">
        {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />} How folders are named
      </button>
      {open && (
        <div className="mt-2 flex flex-col gap-2.5">
          {TEMPLATE_FIELDS.map(({ key, label }) => (
            <TemplateField key={key} field={key} label={label} saved={templates[key]} onSave={(text) => onChange((o) => ({ ...o, templates: { ...o.templates, [key]: text } }))} />
          ))}
          <div>
            <p className="mb-1">A / starts a subfolder. These words are filled in for each frame:</p>
            <p className="flex flex-wrap gap-1">
              {TEMPLATE_TOKENS.map((t) => <code key={t.token} title={`For example ${t.example}`} className="rounded bg-surface-hover px-1 text-[11px] text-content">{`{${t.token}}`}</code>)}
            </p>
          </div>
        </div>
      )}
    </section>
  );
}

function TemplateField({ field, label, saved, onSave }: { field: keyof ImportTemplates; label: string; saved: string; onSave: (text: string) => Promise<void> }) {
  /** What is typed and not taken yet: while editing, on its way, or refused. */
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const text = draft ?? saved;
  const standard = DEFAULT_IMPORT_TEMPLATES[field];
  // Enter is followed by a blur: the same text is sent once, accepted or refused.
  const sent = useRef<string | null>(null);
  const save = (next: string) => {
    // Asked first: while it is on its way `saved` already reads the same, and a refusal must find the draft still here.
    if (next === sent.current) return;
    if (next === saved) { setDraft(null); setError(null); return; }
    sent.current = next;
    setDraft(next);
    onSave(next)
      .then(() => { sent.current = null; setDraft((d) => (d === next ? null : d)); setError(null); })
      // `useImportPlan` logs it; the backend's words say what is wrong with the template.
      .catch((err) => setError(errorText(err)));
  };
  return (
    <div className="flex flex-col gap-0.5">
      <div className="flex items-baseline justify-between">
        <label htmlFor={`template-${field}`} className="text-content">{label}</label>
        {text !== standard && <Button variant="link" size="sm" aria-label={`Reset the folder of ${label.toLowerCase()} to default`} onClick={() => save(standard)}>Reset to default</Button>}
      </div>
      <TextInput
        id={`template-${field}`}
        className={`w-full font-mono !text-[11.5px] ${error ? '!border-error' : ''}`}
        value={text}
        spellCheck={false}
        aria-invalid={error !== null}
        aria-describedby={`template-${field}-note`}
        onChange={(e) => { sent.current = null; setDraft(e.target.value); }}
        onBlur={() => save(text)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') save(text);
          if (e.key === 'Escape') { e.preventDefault(); setDraft(null); setError(null); }
        }}
      />
      {error
        ? <p id={`template-${field}-note`} role="alert" className="break-words text-error">{error}. Still in use: <span className="font-mono text-[11px]">{saved}</span></p>
        : <p id={`template-${field}-note`} className="break-words text-[11px] text-content-faint">{templateExample(field, text)}</p>}
    </div>
  );
}

const FOLLOW_UPS: { key: keyof ImportFollowUp; label: string }[] = [
  { key: 'group', label: 'Group lights into objects' },
  { key: 'matchCalibration', label: 'Match flats and darks to them' },
  { key: 'analyze', label: 'Analyze the lights (the slowest step)' },
];

function FollowUp({ followUp, onChange }: { followUp: ImportFollowUp; onChange: ChangeOptions }) {
  const [error, setError] = useState<string | null>(null);
  return (
    <section aria-label="After the copy" className="flex flex-col gap-1.5">
      <h3 className="font-semibold text-content">After the copy</h3>
      {FOLLOW_UPS.map(({ key, label }) => (
        <Checkbox
          key={key}
          size="sm"
          label={label}
          checked={followUp[key]}
          onChange={(on) => {
            setError(null);
            onChange((o) => ({ ...o, followUp: { ...o.followUp, [key]: on } })).catch((err) => setError(errorText(err)));
          }}
        />
      ))}
      {error && <p role="alert" className="text-error">{error}</p>}
    </section>
  );
}
