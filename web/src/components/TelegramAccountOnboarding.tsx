import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, UnauthorizedError, OperatorRequiredError, HttpError, ApiError } from '@/lib/api';
import { AUTH_EVENTS } from '@/lib/auth';
import { Button, Card } from '@/components/ui';
import { t } from '@/lib/i18n';

const root = '/api/telegram-account/onboarding';
interface Preview {
  alias: string;
  agent: string;
  native_library: string;
  native_digest: string;
  existing: boolean;
  resumable: boolean;
  saved_credentials: boolean;
  existing_api_id: number | null;
}
interface Candidate {
  alias: string;
  agent: string;
  self_id: number;
  owner_id: number;
  owner_chat_id: number;
}
interface Status {
  phase: keyof typeof phaseKeys;
  alias: string | null;
  setup_id: string | null;
  prompt: 'phone' | 'code' | 'password' | null;
  prompt_id: string | null;
  qr_matrix: string[] | null;
  candidate: Candidate | null;
  chat_allowed: boolean;
  chat_consent_after_binding: boolean;
  verified_identity: string | null;
  authenticated_self_id?: number | null;
}
const phaseKeys = {
  idle: 'telegram_account.phase.idle',
  needs_setup: 'telegram_account.phase.needs_setup',
  connecting: 'telegram_account.phase.connecting',
  login: 'telegram_account.phase.login',
  qr: 'telegram_account.phase.qr',
  confirm_owner: 'telegram_account.phase.confirm_owner',
  authenticated_unbound: 'telegram_account.phase.authenticated_unbound',
  discovering_owner: 'telegram_account.phase.discovering_owner',
  starting: 'telegram_account.phase.starting',
  verifying: 'telegram_account.phase.verifying',
  connected: 'telegram_account.phase.connected',
  needs_consent: 'telegram_account.phase.needs_consent',
  needs_reverification: 'telegram_account.phase.needs_reverification',
  restart_required: 'telegram_account.phase.restart_required',
  peer_unavailable: 'telegram_account.phase.peer_unavailable',
  unavailable: 'telegram_account.phase.unavailable',
} as const;
const promptKeys = {
  phone: 'telegram_account.prompt.phone',
  code: 'telegram_account.prompt.code',
  password: 'telegram_account.prompt.password',
} as const;
const errorKeys = {
  failed: 'telegram_account.failed',
  native_library_missing: 'telegram_account.native_library_missing',
  owner_required: 'telegram_account.owner_required',
  native_trust_required: 'telegram_account.native_trust_required',
  pending_incompatible: 'telegram_account.pending_incompatible',
} as const;
const inputClass = 'w-full rounded-[var(--radius-md)] border border-pc-border bg-pc-base px-3 py-2 text-sm text-pc-text';
function post<T = unknown>(path: string, data: unknown): Promise<T> {
  return apiFetch<T>(root + path, { method: 'POST', body: JSON.stringify(data), cache: 'no-store' });
}
function forbidden(error: unknown): boolean {
  return error instanceof UnauthorizedError || error instanceof OperatorRequiredError ||
    ((error instanceof HttpError || error instanceof ApiError) && [401, 403, 404].includes(error.status));
}
function validCandidate(candidate: Candidate | null): candidate is Candidate {
  return !!candidate && typeof candidate.alias === 'string' && typeof candidate.agent === 'string' &&
    [candidate.self_id, candidate.owner_id, candidate.owner_chat_id].every(id => Number.isSafeInteger(id) && id > 0);
}

/** Local paired-dashboard wizard. Only the server can authorize a setup ID,
 * prompt, exact enrollment, or Chat grant. Credentials are write-only React
 * state, cleared at submission or authorization loss; no local persistence. */
type View = 'bind' | 'access' | 'credentials' | 'native';
interface Credentials { configured: boolean; api_id: number | null; authenticated_checkpoint: boolean; }
interface NativeStatus { path: string; sha256: string | null; trusted: boolean; }
export function TelegramAccountOnboarding({ channelAlias, onBound, view = 'bind' }: { channelAlias: string; onBound?: () => void; view?: View }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [fresh, setFresh] = useState(false);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [credentials, setCredentials] = useState<Credentials | null>(null);
  const [nativeStatus, setNativeStatus] = useState<NativeStatus | null>(null);
  const prepared = useRef(false);
  const [identity, setIdentity] = useState('');
  const [apiId, setApiId] = useState('');
  const [apiHash, setApiHash] = useState('');
  const [loginMethod, setLoginMethod] = useState<'qr' | 'phone'>('qr');
  const [promptValue, setPromptValue] = useState('');
  const [allowChat, setAllowChat] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<keyof typeof errorKeys | null>(null);
  const refreshSequence = useRef(0);
  const authorityGeneration = useRef(0);
  const statusRequest = useRef<AbortController | null>(null);
  const busyRef = useRef(false);
  const freshRef = useRef(false);

  const clearInputs = useCallback(() => {
    setPreview(null); setCredentials(null); setNativeStatus(null); setApiId(''); setApiHash('');
    setPromptValue(''); setAllowChat(false); setIdentity(''); setLoginMethod('qr');
  }, []);
  const invalidate = useCallback(() => {
    authorityGeneration.current++;
    refreshSequence.current++;
    statusRequest.current?.abort();
    statusRequest.current = null;
    busyRef.current = false;
    freshRef.current = false;
    setBusy(false); setFresh(false); setStatus(null); setError(null);
    prepared.current = false; clearInputs();
  }, [clearInputs, channelAlias]);
  const refresh = useCallback(async () => {
    if (busyRef.current || (statusRequest.current && !statusRequest.current.signal.aborted)) return;
    const sequence = ++refreshSequence.current;
    const generation = authorityGeneration.current;
    statusRequest.current?.abort();
    const controller = new AbortController();
    statusRequest.current = controller;
    const current = () => sequence === refreshSequence.current && generation === authorityGeneration.current;
    try {
      // AbortSignal prevents apiFetch's GET coalescer from reusing an older
      // pre-mutation or pre-authorization response.
      const next = await apiFetch<Status>(root + '/status', { cache: 'no-store', signal: controller.signal });
      if (!current()) return;
      if (!next || !Object.prototype.hasOwnProperty.call(phaseKeys, next.phase) ||
          (next.prompt !== null && !Object.prototype.hasOwnProperty.call(promptKeys, next.prompt))) throw new Error('invalid setup status');
      const otherAlias = channelAlias && (next.alias !== null || next.setup_id || next.candidate) && next.alias !== channelAlias;
      if (next.phase === 'unavailable' || otherAlias) {
        clearInputs();
        setStatus({phase:'unavailable',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,chat_consent_after_binding:false,verified_identity:null});
      } else {
        setStatus(next);
      }
      freshRef.current = true;
      setFresh(true);
    } catch (err) {
      if (!current() || controller.signal.aborted) return;
      if (forbidden(err)) {
        invalidate();
      } else {
        // A transient error never leaves a usable stale QR, prompt or
        // candidate. The current card may remain to explain retrying.
        freshRef.current = false;
        setFresh(false);
        prepared.current = false;
        clearInputs();
        setStatus(currentStatus => currentStatus ? {
          phase:'unavailable',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,chat_consent_after_binding:false,verified_identity:null,
        } : null);
        setError('failed');
      }
    } finally {
      if (statusRequest.current === controller) statusRequest.current = null;
    }
  }, [clearInputs, invalidate, channelAlias]);
  useEffect(() => {
    void refresh();
    const lost = () => invalidate();
    const replaced = () => { invalidate(); void refresh(); };
    window.addEventListener(AUTH_EVENTS.unauthorized, lost);
    window.addEventListener(AUTH_EVENTS.reauth, lost);
    window.addEventListener(AUTH_EVENTS.accessLost, lost);
    window.addEventListener(AUTH_EVENTS.sessionEnded, lost);
    window.addEventListener(AUTH_EVENTS.credentialsChanged, replaced);
    window.addEventListener(AUTH_EVENTS.resumed, replaced);
    const storageChanged = (event: StorageEvent) => {
      if (event.key === 'zeroclaw_token' || event.key === null) replaced();
    };
    window.addEventListener('storage', storageChanged);
    return () => {
      authorityGeneration.current++; refreshSequence.current++; statusRequest.current?.abort();
      window.removeEventListener(AUTH_EVENTS.unauthorized, lost);
      window.removeEventListener(AUTH_EVENTS.reauth, lost);
      window.removeEventListener(AUTH_EVENTS.accessLost, lost);
      window.removeEventListener(AUTH_EVENTS.sessionEnded, lost);
      window.removeEventListener(AUTH_EVENTS.credentialsChanged, replaced);
      window.removeEventListener(AUTH_EVENTS.resumed, replaced);
      window.removeEventListener('storage', storageChanged);
    };
  }, [refresh, invalidate]);
  const available = status !== null;
  useEffect(() => {
    if (!available) return;
    const timer = window.setInterval(() => { void refresh(); }, 1500);
    return () => window.clearInterval(timer);
  }, [available, refresh]);
  useEffect(() => { setPromptValue(''); }, [status?.setup_id, status?.prompt_id]);
  useEffect(() => { setAllowChat(false); }, [status?.setup_id, status?.candidate?.alias, status?.candidate?.agent,
    status?.candidate?.self_id, status?.candidate?.owner_id, status?.candidate?.owner_chat_id]);

  const action = async <T,>(work: () => Promise<T>, applied?: (value: T) => void) => {
    if (busyRef.current || !freshRef.current) return;
    const generation = authorityGeneration.current;
    busyRef.current = true; freshRef.current = false;
    refreshSequence.current++; statusRequest.current?.abort();
    setBusy(true); setFresh(false); setError(null);
    try {
      const result = await work();
      if (generation === authorityGeneration.current) applied?.(result);
    } catch (err) {
      if (generation === authorityGeneration.current) {
        if (forbidden(err)) invalidate();
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_native_library_missing') setError('native_library_missing');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_native_trust_required') setError('native_trust_required');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_pending_incompatible') setError('pending_incompatible');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_account_owner_required') { clearInputs(); setError('owner_required'); }
        else setError('failed');
      }
    } finally {
      if (generation === authorityGeneration.current) {
        busyRef.current = false; setBusy(false);
        await refresh();
      }
    }
  };
  const prepare = async () => {
    if (!channelAlias || view === 'access') return;
    prepared.current = true;
    await action(async () => {
      if (view === 'native') {
        const next = await post<NativeStatus>('/native/status', { alias: channelAlias });
        return { native: next };
      }
      const next = await post<Preview>('/preview', { alias: channelAlias });
      if (next.alias !== channelAlias || !next.agent || !/^[a-f0-9]{64}$/.test(next.native_digest)) throw new Error('invalid setup preview');
      const nextCredentials = await post<Credentials>('/credentials/status', { alias: channelAlias, agent: next.agent });
      return { preview: next, credentials: nextCredentials };
    }, result => {
      if ('native' in result && result.native) setNativeStatus(result.native);
      if ('preview' in result && result.preview && result.credentials) {
        setPreview(result.preview); setCredentials(result.credentials);
        setApiId(result.credentials.api_id?.toString() ?? '');
      }
    });
  };
  useEffect(() => {
    if (fresh && !busy && !prepared.current && channelAlias && view !== 'access') {
      if (view === 'native' || (view === 'credentials' && status?.phase !== 'unavailable') || ['idle', 'needs_setup'].includes(status?.phase ?? '')) void prepare();
    }
  }, [fresh, busy, status?.phase, channelAlias, view]); // one preflight per mounted view or explicit retry
  if (!status) return null;

  const phase = fresh || busy ? status.phase : "unavailable";
  const canStart = fresh && (phase === 'idle' || phase === 'needs_setup');
  const active = fresh && (phase === 'connected' || phase === 'needs_consent');
  const candidate = fresh && validCandidate(status.candidate) ? status.candidate : null;
  return (
    <Card className="p-5 space-y-4 max-w-3xl">
      <div>
        <h2 className="text-base font-semibold">{view === 'native' ? t('telegram_account.tab.native') : view === 'credentials' ? t('telegram_account.credentials.title') : view === 'access' ? t('telegram_account.access.title') : t('telegram_account.title')}</h2>
        {!active && (view === 'bind') && <p className="text-sm text-pc-text-muted">{t('telegram_account.description')}</p>}
      </div>
      <p className={phase === 'confirm_owner' ? 'sr-only' : 'text-sm font-medium'} aria-live="polite">{t(phaseKeys[phase])}</p>
      {error && <p role="alert" className="text-sm text-status-error">{t(errorKeys[error])}</p>}
      {view === 'native' && nativeStatus && <dl className="text-sm break-all">
        <dt>{t('telegram_account.native.path')}</dt><dd>{nativeStatus.path}</dd>
        <dt>{t('telegram_account.native.sha')}</dt><dd className="font-mono">{nativeStatus.sha256 ?? t('telegram_account.native.unavailable')}</dd>
        <dt>{t('telegram_account.native.trust')}</dt><dd>{nativeStatus.trusted ? t('telegram_account.native.verified') : t('telegram_account.native.admin_required')}</dd>
      </dl>}
      {view === 'credentials' && preview && credentials && (
        credentials.configured ? <p className="text-sm">{t('telegram_account.credentials.configured')} ({t('telegram_account.api_id')} {credentials.api_id})</p> :
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          const id = Number(apiId);
          if (!Number.isSafeInteger(id) || id < 1 || id > 2147483647 || !/^[a-fA-F0-9]{32}$/.test(apiHash)) return;
          const payload = { alias: preview.alias, agent: preview.agent, trusted_library_digest: preview.native_digest, api_id: id, api_hash: apiHash };
          setApiHash('');
          void action(() => post('/credentials', payload), () => setCredentials({configured:true,api_id:id,authenticated_checkpoint:false}));
        }}>
          <label className="block text-sm">{t('telegram_account.api_id')}<input className={inputClass} type="number" min="1" max="2147483647" value={apiId} onChange={e=>setApiId(e.target.value)} required /></label>
          <label className="block text-sm">{t('telegram_account.api_hash')}<input className={inputClass} type="password" maxLength={32} pattern="[A-Fa-f0-9]{32}" autoComplete="off" value={apiHash} onChange={e=>setApiHash(e.target.value)} required /></label>
          <p className="text-xs text-pc-text-muted">{t('telegram_account.storage')}</p>
          <Button type="submit" disabled={busy}>{t('telegram_account.credentials.save')}</Button>
        </form>
      )}
      {view === 'bind' && canStart && credentials?.configured === false && <p className="text-sm">{t('telegram_account.credentials.first')}</p>}
      {view === 'bind' && canStart && preview && credentials?.configured && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          void action(() => post('/authenticate', { alias:preview.alias, agent:preview.agent, trusted_library_digest:preview.native_digest, login_method:loginMethod }));
        }}>
          <fieldset className="space-y-1 text-sm">
            <legend>{t('telegram_account.login_method')}</legend>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'qr'} onChange={()=>setLoginMethod('qr')}/>{t('telegram_account.login_qr')}</label>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'phone'} onChange={()=>setLoginMethod('phone')}/>{t('telegram_account.login_phone')}</label>
          </fieldset>
          <Button type="submit" disabled={busy}>{t('telegram_account.connect')}</Button>
        </form>
      )}
      {view === 'bind' && fresh && (status.authenticated_self_id || candidate) && <div className="text-sm">
        <p>{t('telegram_account.self_id')}: {status.authenticated_self_id ?? candidate?.self_id}</p>
        {!active && (view === 'bind') && <p>{t('telegram_account.access.configure')}</p>}
      </div>}
      {view === 'access' && fresh && phase === 'authenticated_unbound' && status.setup_id && (
        <form className="space-y-3" onSubmit={e=>{
          e.preventDefault();
          const owner = identity.trim();
          if (!/^@?[A-Za-z0-9_]{1,64}$/.test(owner)) return;
          void action(()=>post('/access',{setup_id:status.setup_id,owner_identity:owner}));
        }}>
          <label className="block text-sm">{t('telegram_account.owner_identity')}<input className={inputClass} value={identity} onChange={e=>setIdentity(e.target.value)} required maxLength={65} pattern="@?[A-Za-z0-9_]+" autoComplete="off"/></label>
          <Button type="submit" disabled={busy || !identity.trim()}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {view === 'access' && canStart && <p className="text-sm">{t('telegram_account.access.login_first')}</p>}
      {view !== 'access' && error && <Button variant="ghost" disabled={busy} onClick={()=>void prepare()}>{t('telegram_account.retry')}</Button>}
      {(view === 'bind') && fresh && phase === 'qr' && status.qr_matrix && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.qr_scan')}</p>
          <LoginQr rows={status.qr_matrix} />
        </div>
      )}
      {(view === 'bind') && fresh && phase === 'login' && status.setup_id && status.prompt && status.prompt_id && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          if (!freshRef.current || busyRef.current || !promptValue) return;
          const value = promptValue;
          setPromptValue('');
          void action(() => post('/answer', { setup_id: status.setup_id, prompt_id: status.prompt_id, value }));
        }}>
          <label className="block text-sm">{t(promptKeys[status.prompt])}<input className={inputClass} type="password" autoComplete="off" value={promptValue} onChange={e => setPromptValue(e.target.value)} required maxLength={256} /></label>
          <Button type="submit" disabled={busy || !promptValue}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {(view === 'access') && phase === 'confirm_owner' && candidate && status.setup_id && (
        <div className="space-y-3">
          <div className="text-sm rounded border border-pc-border p-3">
            <p>{t('telegram_account.alias')}: {candidate.alias}</p>
            <p>{t('telegram_account.self_id')}: {candidate.self_id}</p>
            <p>{t('telegram_account.owner_identity')}: {status.verified_identity}</p>
            <p>{t('telegram_account.owner_id')}: {candidate.owner_id}</p>
            <p>{t('telegram_account.chat_id')}: {candidate.owner_chat_id}</p>
            <p>{t('telegram_account.agent')}: {candidate.agent}</p>
          </div>
          {!status.chat_consent_after_binding && <label className="flex gap-2 text-sm"><input type="checkbox" checked={allowChat} onChange={e => setAllowChat(e.target.checked)} />{t('telegram_account.remember_chat')}</label>}
          <Button disabled={busy} onClick={() => void action(() => post('/confirm', { setup_id: status.setup_id, allow_chat: !status.chat_consent_after_binding && allowChat }), () => onBound?.())}>{t('telegram_account.finish')}</Button>
        </div>
      )}
      {fresh && status.setup_id && ['connecting', 'login', 'qr', 'authenticated_unbound', 'discovering_owner', 'confirm_owner'].includes(phase) && (view === 'bind' || view === 'access') && (
        <Button variant="ghost" disabled={busy} onClick={() => {
          setPromptValue(''); setAllowChat(false);
          void action(() => post('/cancel', { setup_id: status.setup_id }));
        }}>{t('common.cancel')}</Button>
      )}
      {(view === 'access') && active && candidate && (
        <div className="space-y-2">
          <details className="text-sm text-pc-text-muted">
            <summary className="cursor-pointer">{t('telegram_account.identity_details')}</summary>
            <div className="mt-2 space-y-1">
              {!channelAlias && <p>{t('telegram_account.alias')}: {candidate.alias}</p>}
              <p>{t('telegram_account.owner_id')}: {candidate.owner_id}</p>
              <p>{t('telegram_account.agent')}: {candidate.agent}</p>
            </div>
          </details>
          <div className="space-y-2 border-t border-pc-border pt-3 text-sm">
            <p className="font-medium">{t('telegram_account.chat.title')}</p>
            <p aria-live="polite">{t(status.chat_allowed ? 'telegram_account.chat.enabled' : 'telegram_account.chat.disabled')}</p>
            {!status.chat_allowed && <p className="text-xs text-pc-text-muted">{t('telegram_account.remember_chat')}</p>}
            <Button
              variant={status.chat_allowed ? 'ghost' : 'primary'}
              aria-label={t(status.chat_allowed ? 'telegram_account.chat.disable' : 'telegram_account.chat.enable')}
              disabled={busy}
              onClick={() => void action(() => post('/consent', { allow_chat: !status.chat_allowed }))}
            >{t(status.chat_allowed ? 'entity_toggle.disable' : 'entity_toggle.enable')}</Button>
          </div>
          <p className="text-xs text-pc-text-muted">{t('telegram_account.voice_later')}</p>
        </div>
      )}
    </Card>
  );
}

/** The native owner supplies only the QR module matrix. No external image or
 * URL is created; this SVG includes the standard four-module quiet zone. */
function LoginQr({ rows }: { rows: string[] }) {
  if (!Array.isArray(rows)) return null;
  const width = rows.length;
  if (width < 21 || width > 177 || (width - 21) % 4 !== 0 ||
      rows.some(row => typeof row !== 'string' || row.length !== width || /[^01]/.test(row))) return null;
  const path = rows.flatMap((row, y) => Array.from(row, (bit, x) => bit === '1' ? `M${x + 4} ${y + 4}h1v1h-1z` : '')).join('');
  const size = width + 8;
  return <svg role="img" aria-label={t('telegram_account.login_qr')} className="w-64 max-w-full h-auto" viewBox={`0 0 ${size} ${size}`} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="white" /><path d={path} fill="black" />
  </svg>;
}
